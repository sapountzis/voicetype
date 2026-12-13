# Test fixtures

| File | Source | sha256 |
|---|---|---|
| `jfk.wav` | whisper.cpp `samples/jfk.wav` at commit b0a11594aec50892a02cd8d129eee2dfe93a8bb8, a public-domain speech excerpt, 11 s, 16 kHz mono | 59dfb9a4acb36fe2a2affc14bacbee2920ff435cb13cc314a08c13f66ba7860e |

Tests build the other cases from it: pauses inserted, silence only, speech 25 dB quieter, and over 30 s of speech.
