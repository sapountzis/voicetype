"""An external client for the disposable desktop fixture."""
import os
from pathlib import Path
import wave

from contract import FIXTURE, TranscriptionStub, grpc, transcribe, v1

path, = (Path(os.environ["XDG_RUNTIME_DIR"]) / "voicetype").glob("*/transcription-v1.sock")
with grpc.insecure_channel(f"unix:{path}", options=[("grpc.default_authority", "localhost")]) as channel:
    with wave.open(str(FIXTURE)) as wav:
        wav.setpos(wav.getnframes() // 2)
        result = transcribe(TranscriptionStub(channel), wav, save=True)
        assert result.state == v1.COMMITTED
        assert "fellow americans" not in result.text.lower()
