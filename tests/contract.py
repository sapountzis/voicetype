"""Cross-language contract and activation test. See docs/service.md."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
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
for folder, name in [(ROOT / "api/v1", "transcription"), (ROOT / "api", "management")]:
    assert protoc.main(["protoc", f"-I{folder}", f"--python_out={tools.name}",
                        f"--grpc_python_out={tools.name}", str(folder / f"{name}.proto")]) == 0
sys.path[:0] = [tools.name, str(ROOT / "api")]
import transcription_pb2 as v1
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
    public = runtime / "transcription-v1.sock"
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
                results = list(pool.map(lambda _: stub.GetCapabilities(v1.Empty(), timeout=6), range(4)))
            assert all(c == results[0] for c in results)
            caps = results[0]
            assert caps.ready and caps.major == 1 and caps.streaming and caps.recovery_seconds == 86400
            assert caps.format == v1.PCM_S16LE_MONO_16000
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
    for fixture in json.loads((ROOT / "api/v1/fixtures.json").read_text()):
        message = getattr(v1, fixture["type"])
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

    def recording():
        return v1.Recording(key=secrets.token_bytes(32), profile=profile.bytes, started_ms=time.time_ns()//1_000_000)

    def start(key, major=1):
        return v1.Input(open=v1.Open(major=major, recording=key, format=v1.PCM_S16LE_MONO_16000, save_history=True))

    def frames(key, raw):
        yield start(key)
        for i in range(0,len(raw),3200):
            yield v1.Input(audio=v1.Audio(offset=i//2, pcm=raw[i:i+3200]))
        yield v1.Input(finish=len(raw)//2)

    with activated(home) as (stub, manager, caps, process):
        assert caps.profile == profile.bytes
        watch = stub.WatchCapabilities(v1.Empty(), timeout=12)
        assert next(watch) == caps
        models = home / "inference/models"
        hidden = models.rename(home / "inference/paused")
        assert not next(watch).ready
        hidden.rename(models)
        assert next(watch) == caps
        watch.cancel()
        assert stub.Resolve(recording(),timeout=2).state == v1.UNKNOWN
        error(grpc.StatusCode.UNIMPLEMENTED,lambda:list(stub.Transcribe(iter([start(recording(),2)]),timeout=3)))
        for bad in (v1.Audio(pcm=b"x"),v1.Audio(offset=1,pcm=b"xx"),v1.Audio(pcm=bytes(6402))):
            error(grpc.StatusCode.INVALID_ARGUMENT, lambda:list(stub.Transcribe(
                iter([start(recording()),v1.Input(audio=bad)]),timeout=3)))
        key = recording()
        gate = threading.Event()

        def hold():
            yield start(key)
            gate.wait(5)

        stream = stub.Transcribe(hold(),timeout=10)
        assert next(stream).phase == v1.STARTING
        error(grpc.StatusCode.FAILED_PRECONDITION,lambda:manager.Restart(admin.Empty(),timeout=2))
        error(grpc.StatusCode.FAILED_PRECONDITION,lambda:manager.Drain(admin.Empty(),timeout=2))
        assert stub.Cancel(key,timeout=2).state == v1.CANCELLED
        gate.set()
        assert list(stream)[-1].result.state == v1.CANCELLED
        assert not list(home.glob("run/voicetype/*/asr.sock"))
        print("Activation race, permissions, capability isolation, malformed input, busy and cancel passed")

        manager.WriteVocabulary(admin.Vocabulary(content="Americans"),timeout=3)
        assert manager.ReadVocabulary(admin.Empty(),timeout=3).content == "Americans"
        key = recording()
        interrupted = list(frames(key,pcm))[:3]
        error(grpc.StatusCode.CANCELLED,lambda:list(stub.Transcribe(iter(interrupted),timeout=10)))
        assert stub.Resolve(key,timeout=2).state == v1.INCOMPLETE
        events = stub.Transcribe(frames(key,pcm),timeout=180)
        for event in events:
            if event.phase == v1.FINISHING:
                events.cancel()
                break
        else:
            raise AssertionError("Missing finish acknowledgement")
        wait(lambda:stub.Resolve(key,timeout=2).state == v1.COMMITTED,180)
        result = stub.Resolve(key,timeout=2)
        assert "fellow americans" in result.text.lower()
        error(grpc.StatusCode.ALREADY_EXISTS,lambda:list(stub.Transcribe(frames(key,pcm),timeout=5)))
        assert len(manager.List(admin.Page(),timeout=3).entries)==1

        def unsaved(_):
            with wave.open(str(FIXTURE)) as wav:
                return transcribe(stub,wav)

        with ThreadPoolExecutor(2) as pool:
            assert all(r == result for r in pool.map(unsaved,range(2)))
        assert len(manager.List(admin.Page(),timeout=3).entries)==1
        quiet = recording()
        silence = bytes(601 * 32000)
        observations = list(stub.Transcribe(frames(quiet,silence),timeout=90))
        assert observations[-1].result.state == v1.NO_SPEECH
        progress = [e.speech.samples for e in observations if e.HasField("speech")]
        assert all(0 < b - a <= 16000 for a, b in zip([0] + progress, progress + [601 * 16000 + 1]))
        print("Disconnect, commit recovery, simultaneous consumers and no-speech passed")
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

    with activated(home) as (stub, manager, _, _):
        assert stub.Resolve(key,timeout=3) == result
        assert stub.Resolve(quiet,timeout=3).state == v1.NO_SPEECH
        entries = manager.List(admin.Page(),timeout=3).entries
        assert len(entries)==1 and not entries[0].desktop
        manager.Delete(admin.EntryId(id=entries[0].id),timeout=3)
        assert stub.Resolve(key,timeout=3).state == v1.DELETED
        error(grpc.StatusCode.ALREADY_EXISTS,lambda:list(stub.Transcribe(frames(key,pcm),timeout=5)))
        print("Restart, deletion and replay rejection passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp",prefix="vt-") as directory:
        test(Path(directory))
