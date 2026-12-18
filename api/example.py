"""Transcribe a local WAV file without changing desktop History."""
import os
import sys
import threading
import wave
from pathlib import Path

import grpc
import transcription_pb2 as v2
from transcription_pb2_grpc import TranscriptionStub


def transcribe(stub, wav, *, save=False):
    capabilities = stub.GetCapabilities(v2.Empty(), timeout=5)
    if not (capabilities.ready and capabilities.major == 2 and capabilities.streaming
            and capabilities.format == v2.PCM_S16LE_MONO_16000):
        raise RuntimeError("Compatible speech service unavailable")
    accepted = threading.Event()

    def upload():
        yield v2.Input(open=v2.Open(major=2, profile=capabilities.profile,
                                    format=capabilities.format, save_history=save))
        if not accepted.wait(5):
            return
        offset = 0
        while pcm := wav.readframes(1600):
            yield v2.Input(audio=v2.Audio(offset=offset, pcm=pcm))
            offset += len(pcm) // 2
        yield v2.Input(finish=offset)

    for event in stub.Transcribe(upload(), timeout=300):
        if event.phase == v2.STARTING:
            accepted.set()
        if event.HasField("result"):
            return event.result
    raise RuntimeError("Stream ended without a final result.")


def main():
    socket = Path(os.environ["XDG_RUNTIME_DIR"]) / "voicetype/transcription-v2.sock"
    with wave.open(sys.argv[1]) as wav, grpc.insecure_channel(
        f"unix:{socket}", options=[("grpc.default_authority", "localhost")]
    ) as channel:
        if (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) != (16000, 1, 2):
            sys.exit("Expected a 16 kHz, mono, signed PCM16 WAV file")
        result = transcribe(TranscriptionStub(channel), wav)
        print(result.text)


if __name__ == "__main__":
    main()
