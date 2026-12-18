"""Cross-language contract and activation test. See docs/service.md."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import wave

import grpc
from google.protobuf.json_format import ParseDict
from grpc_tools import protoc

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/release/voicetyped"
FIXTURE = ROOT / "tests/fixtures/jfk.wav"
tools = tempfile.TemporaryDirectory()
for folder, name in [(ROOT / "api/v2", "transcription"), (ROOT / "api", "management")]:
    assert protoc.main(["protoc", f"-I{folder}", f"--python_out={tools.name}",
                        f"--grpc_python_out={tools.name}", str(folder / f"{name}.proto")]) == 0
sys.path[:0] = [tools.name, str(ROOT / "api")]
import transcription_pb2 as v2
from transcription_pb2_grpc import TranscriptionStub
import management_pb2 as admin
from management_pb2_grpc import ManagementStub
from example import transcribe


def wait(check, seconds=10):
    deadline = time.monotonic() + seconds
    while not (value := check()):
        if time.monotonic() >= deadline:
            raise TimeoutError("Timed out waiting for fixture")
        time.sleep(0.02)
    return value


def error(code, operation):
    try:
        operation()
    except grpc.RpcError as e:
        assert e.code() == code, e.code()
    else:
        raise AssertionError(f"Expected {code}")


@contextmanager
def activated(home):
    runtime = home / "run/voicetype"
    public = runtime / "transcription-v2.sock"
    public.unlink(missing_ok=True)
    env = dict(HOME=str(home), XDG_RUNTIME_DIR=str(home / "run"), PATH="/usr/bin:/bin")
    proc = subprocess.Popen(["systemd-socket-activate", "-E", "HOME", "-E", "XDG_RUNTIME_DIR",
                             "-l", public, BINARY, "--activated", home], env=env)
    try:
        wait(public.is_socket)
        public.chmod(0o600)  # Equivalent of SocketMode=0600 in the installed unit.
        assert stat.S_IMODE(runtime.stat().st_mode) == 0o700
        assert Path(f"/proc/{proc.pid}/exe").resolve().name == "systemd-socket-activate"
        with grpc.insecure_channel(f"unix:{public}", options=[("grpc.default_authority", "localhost")]) as channel:
            stub = TranscriptionStub(channel)
            with ThreadPoolExecutor(4) as pool:
                results = list(pool.map(lambda _: stub.GetCapabilities(v2.Empty(), timeout=6), range(4)))
            assert all(c == results[0] for c in results)
            caps = results[0]
            assert caps.ready and caps.major == 2 and caps.streaming
            assert caps.format == v2.PCM_S16LE_MONO_16000
            assert caps.max_samples >= 601 * 16_000 and caps.max_chunk_bytes >= 3200
            assert not list(runtime.glob("*/asr.sock")), "discovery started the model"
            path = next(runtime.glob("*/admin.sock"))
            assert stat.S_IMODE(path.stat().st_mode) == 0o600
            error(grpc.StatusCode.UNIMPLEMENTED, lambda: ManagementStub(channel).List(admin.Page(),timeout=3))
            with grpc.insecure_channel(f"unix:{path}", options=[("grpc.default_authority", "localhost")]) as private:
                yield stub, ManagementStub(private), caps, proc
    finally:
        if proc.poll() is None:
            proc.terminate()
        proc.wait(timeout=10)


def test(home):
    for fixture in json.loads((ROOT / "api/v2/fixtures.json").read_text()):
        message = getattr(v2, fixture["type"])
        expected = ParseDict(fixture["fields"], message())
        assert message.FromString(bytes.fromhex(fixture["wire"])) == expected

    (home / "run/voicetype").mkdir(mode=0o700,parents=True)
    (home / "state").mkdir()
    (home / "vendor").symlink_to(ROOT / "vendor")
    (home / "inference").mkdir()
    for name in ("vendor", "serve.sh", "models"):
        (home / "inference" / name).symlink_to(ROOT / "inference" / name)
    reg = home / ".config/voicetype/local-apps.toml"
    reg.parent.mkdir(parents=True)
    profile = uuid.uuid4()
    reg.write_text(f'executable = "{BINARY}"\ndata = "{home}/state"\nid = "{profile}"\nportable = "{home}"\n')
    with wave.open(str(FIXTURE)) as wav:
        pcm = wav.readframes(wav.getnframes())

    def start(major=2, identity=profile.bytes, desktop=False):
        return v2.Input(open=v2.Open(major=major, profile=identity, desktop=desktop, format=v2.PCM_S16LE_MONO_16000, save_history=True))

    def frames(raw, desktop=False):
        yield start(desktop=desktop)
        for i in range(0,len(raw),3200):
            yield v2.Input(audio=v2.Audio(offset=i//2, pcm=raw[i:i+3200]))
        yield v2.Input(finish=len(raw)//2)

    with activated(home) as (stub, manager, caps, process):
        assert caps.profile == profile.bytes
        watch = stub.WatchCapabilities(v2.Empty(), timeout=12)
        assert next(watch) == caps
        models = home / "inference/models"
        hidden = models.rename(home / "inference/paused")
        assert not next(watch).ready
        hidden.rename(models)
        assert next(watch) == caps
        watch.cancel()
        error(grpc.StatusCode.UNIMPLEMENTED,lambda:list(stub.Transcribe(iter([start(1)]),timeout=3)))
        error(grpc.StatusCode.FAILED_PRECONDITION,lambda:list(stub.Transcribe(iter([start(identity=b"wrong")]),timeout=3)))
        for bad in (v2.Audio(pcm=b"x"),v2.Audio(offset=1,pcm=b"xx"),v2.Audio(pcm=bytes(6402))):
            error(grpc.StatusCode.INVALID_ARGUMENT, lambda:list(stub.Transcribe(
                iter([start(),v2.Input(audio=bad)]),timeout=3)))
        gate = threading.Event()

        def hold(desktop):
            yield start(desktop=desktop)
            gate.wait(10)

        streams = [stub.Transcribe(hold(i == 0),timeout=12) for i in range(4)]
        assert all(next(s).phase == v2.STARTING for s in streams)
        error(grpc.StatusCode.RESOURCE_EXHAUSTED,lambda:list(stub.Transcribe(iter([start()]),timeout=3)))
        error(grpc.StatusCode.FAILED_PRECONDITION,lambda:manager.Restart(admin.Empty(),timeout=2))
        error(grpc.StatusCode.FAILED_PRECONDITION,lambda:manager.Drain(admin.Empty(),timeout=2))
        for stream in streams:
            stream.cancel()
        gate.set()
        wait(lambda: not manager.Status(admin.Empty(),timeout=3).busy)
        print("Activation, permissions, malformed input, admission and cancellation passed")

        manager.WriteVocabulary(admin.Vocabulary(content="Americans"),timeout=3)
        assert manager.ReadVocabulary(admin.Empty(),timeout=3).content == "Americans"
        interrupted = list(frames(pcm))[:3]
        error(grpc.StatusCode.CANCELLED,lambda:list(stub.Transcribe(iter(interrupted),timeout=10)))
        stream=stub.Transcribe(frames(pcm),timeout=180)
        for event in stream:
            if event.phase == v2.FINISHING:
                stream.cancel()
                break
        wait(lambda: not manager.Status(admin.Empty(),timeout=3).busy)
        assert not manager.List(admin.Page(),timeout=4).entries

        def recognize(desktop):
            events=list(stub.Transcribe(frames(pcm,desktop),timeout=180))
            assert sum(e.HasField("result") for e in events)==1
            result=events[-1].result
            assert result.history==v2.QUEUED and "fellow americans" in result.text.lower()

        with wave.open(str(FIXTURE)) as wav:
            assert transcribe(stub,wav).history==v2.SKIPPED
        with sqlite3.connect(home / "state/history.db") as db:
            db.execute("BEGIN EXCLUSIVE")
            with ThreadPoolExecutor(2) as pool:
                list(pool.map(recognize,[True,False]))
            assert manager.Status(admin.Empty(),timeout=3).pending==2
        entries=manager.List(admin.Page(),timeout=4).entries
        assert sorted(e.desktop for e in entries)==[False,True]
        silence=bytes(601*32000)
        observations=list(stub.Transcribe(frames(silence),timeout=90))
        assert observations[-1].HasField("result") and not observations[-1].result.text
        progress=[e.speech.samples for e in observations if e.HasField("speech")]
        assert all(0 < b-a <= 16000 for a,b in zip([0]+progress,progress+[601*16000+1]))
        print("Concurrent delivery under SQLite lock, no speech and progress passed")
        workers = [int(pid) for file in Path(f"/proc/{process.pid}/task").glob("*/children")
                   for pid in file.read_text().split()]
        assert len(workers) == 1
        worker = Path(f"/proc/{workers[0]}")
        sockets = {os.readlink(fd) for fd in (worker / "fd").iterdir()}
        for table in ("tcp", "tcp6"):
            for line in (worker / "net" / table).read_text().splitlines()[1:]:
                assert f"socket:[{line.split()[9]}]" not in sockets
        assert not any(file.read_text() for file in (worker / "task").glob("*/children"))
        process.kill()
        process.wait(timeout=5)
        wait(lambda: not worker.exists() or (worker / "stat").read_text().split()[2] == "Z")

    with activated(home) as (stub, manager, _, process):
        entries = manager.List(admin.Page(),timeout=4).entries
        assert len(entries)==2
        manager.Delete(admin.EntryId(id=entries[0].id),timeout=4)
        assert list(manager.List(admin.Page(),timeout=4).entries)==[entries[1]]
        gate.clear()
        active=stub.Transcribe(hold(False),timeout=10)
        assert next(active).phase==v2.STARTING
        process.terminate()
        assert process.wait(timeout=8)==0
        gate.set()
        print("Restart, deletion and shutdown during capture passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp",prefix="vt-") as directory:
        test(Path(directory))
