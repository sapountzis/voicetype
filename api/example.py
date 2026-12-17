"""Transcribe a local WAV file without changing desktop History."""
import os
import secrets
import sys
import threading
import time
import wave
from pathlib import Path

import grpc
import transcription_pb2 as v1
from transcription_pb2_grpc import TranscriptionStub


def transcribe(stub, wav, *, save=False):
    capabilities = stub.GetCapabilities(v1.Empty(), timeout=5)
    if not (capabilities.ready and capabilities.major == 1 and capabilities.streaming
            and capabilities.format == v1.PCM_S16LE_MONO_16000):
        raise RuntimeError("Compatible speech service unavailable")
    recording = v1.Recording(profile=capabilities.profile, key=secrets.token_bytes(32),
                             started_ms=time.time_ns() // 1_000_000)
    accepted = threading.Event()

    def upload():
        yield v1.Input(open=v1.Open(major=1, recording=recording,
                                    format=capabilities.format, save_history=save))
        if not accepted.wait(5):
            return
        offset = 0
        while pcm := wav.readframes(1600):
            yield v1.Input(audio=v1.Audio(offset=offset, pcm=pcm))
            offset += len(pcm) // 2
        yield v1.Input(finish=offset)

    for event in stub.Transcribe(upload(), timeout=300):
        if event.phase == v1.STARTING:
            accepted.set()
        if event.HasField("result"):
            return event.result
    raise RuntimeError("Lost result. Resolve the recording before retrying.")


def main():
    socket = Path(os.environ["XDG_RUNTIME_DIR"]) / "voicetype/transcription-v1.sock"
    with wave.open(sys.argv[1]) as wav, grpc.insecure_channel(
        f"unix:{socket}", options=[("grpc.default_authority", "localhost")]
    ) as channel:
        if (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) != (16000, 1, 2):
            sys.exit("Expected a 16 kHz, mono, signed PCM16 WAV file")
        result = transcribe(TranscriptionStub(channel), wav)
        if result.state not in (v1.COMMITTED, v1.NO_SPEECH):
            sys.exit(v1.State.Name(result.state))
        print(result.text)


if __name__ == "__main__":
    main()
