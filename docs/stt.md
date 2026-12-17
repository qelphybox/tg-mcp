# Server-side speech-to-text (self-hosting, opt-in)

get_media `transcribe` asks Telegram for the text of a voice message or video message. Telegram does that only for an account with Telegram Premium, or a few times a week on its free trial. A self-hosted server can fill the gap with its own speech-to-text: when Telegram won't transcribe for the account, the server hears the message itself with [whisper.cpp](https://github.com/ggml-org/whisper.cpp) and a model you choose. The answer says who heard it: `transcribed_by: "telegram"` or `"server"`. ([ADR-0006](adr/0006-server-side-stt-is-opt-in.md), #59)

It is **off unless you turn it on**, it is **not on the hosted instance** (`connector.tgmcp.dev`), and it is only in the `-stt` image: the default image carries no audio or ML code.

## Turn it on

1. Check the CPU: on amd64 the `-stt` image needs x86-64-v3 (AVX2, FMA, F16C: Intel Haswell or AMD Zen, 2013 or later; `grep -o avx2 /proc/cpuinfo | head -1`). Without it, turning speech-to-text on stops the start with a message saying so. arm64 needs nothing beyond its baseline.
2. Use the `-stt` image of a release: `ghcr.io/qelphybox/tg-mcp:<version>-stt` (or `latest-stt`), `linux/amd64` and `linux/arm64`. Building it yourself: `docker build --build-arg CARGO_FEATURES=stt .`, or `cargo run --features stt`.
3. Download a model (not in the image). [`scripts/stt-model.sh`](../scripts/stt-model.sh) fetches one and checks its SHA-256:

   ```sh
   scripts/stt-model.sh base ./models      # → ./models/ggml-base.bin
   ```

4. Mount it read-only and point `TG_MCP_STT_MODEL` at it:

   ```sh
   docker run -d -p 127.0.0.1:8080:8080 -v tg-mcp-data:/data \
     -v "$PWD/models:/models:ro" -e TG_MCP_STT_MODEL=/models/ggml-base.bin \
     ghcr.io/qelphybox/tg-mcp:latest-stt
   ```

The startup log says `server speech-to-text on` with the model, whether it is multilingual and the CPU threads it uses. A model that is missing, unreadable or not a whisper.cpp model stops the start with a message naming `TG_MCP_STT_MODEL`. Unset, the `-stt` image behaves exactly like the default one; set on an image without the feature, it is ignored with a warning.

## When the server transcribes

1. Telegram is always asked first. With Premium, or trial transcriptions left, Telegram's text comes back as before (`transcribed_by: "telegram"`).
2. Only when Telegram won't for this account does the server step in: no Premium and no trial (`PREMIUM_ACCOUNT_REQUIRED`), the week's trial used up (a `FLOOD_WAIT` on transcription), or longer than a free transcription takes. When Telegram heard nothing in it, or the message isn't a voice message or video message, the server doesn't try.
3. The server fetches the file through the account's download limiter, decodes it in memory (Opus in Ogg for voice messages, AAC in MP4 for video messages), runs the model, and answers `status: "done"` with the text, sanitised like any message text.

Bounds:

- **Up to 5 minutes** per message. Longer is an error pointing to `download`, before anything is fetched (and again if the decoded sound turns out longer than the message said).
- **One transcription at a time per server**, at most 3 more waiting. Beyond that, or after waiting 60 s for its turn, the call is an error saying the server is busy and to retry in 30 s; nothing else waits on it.
- Files up to 20 MB.

## Privacy

- The audio and its text **never leave the server**: no third-party service is involved, ever (ADR-0006). The model runs in the server's own process.
- **Nothing is written to disk.** The file is downloaded into memory, decoded in memory and dropped when the call ends; the model file is only read.
- **Nothing heard is logged.** whisper.cpp's and ggml's own logging is switched off; the server logs `server transcription done` with the message id, kind, file size, duration and how long it took, never the words. The acceptance scenario `stt` checks the log for them.

## Which model

Multilingual models detect the language per message. The `.en` models hear English only: don't use them for other languages.

| Model | File | 66 s of speech on 4 vCPU | Peak RSS (whole process) | Quality |
| --- | --- | --- | --- | --- |
| `tiny` | 75 MB | ~2.3 s | ~280 MB | Rough; fine for clear English, weaker for other languages and noise |
| `base` | 142 MB | ~4.4 s | ~385 MB | A sensible default for a small VPS |
| `small` | 466 MB | not measured | ~850 MB (whisper.cpp's own figure) | Noticeably better for Russian and other languages |

`tiny` and `base` measured on a release build with 4 threads, on a minute of this repository's speech fixture (`acceptance/fixtures`, looped). So about 2 s per minute of audio for `tiny` and 4 s for `base`; five minutes, about five times that. The server uses up to 4 CPU threads for one transcription and runs one at a time, so a long message keeps up to 4 cores busy for a while; the rest of the server keeps answering.

Memory: the model is loaded once at startup (its file size, roughly, stays resident); each transcription adds its working buffers (tens of MB for `tiny`, more for bigger models) and the decoded sound (64 KB per second of audio, about 19 MB for five minutes), freed when it ends.

## Check it

`cargo accept stt` with `TG_ACCEPT_STT_MODEL=/path/to/ggml-tiny.bin` (the acceptance workflow does this) has the Peer send the Test account a voice message and a video message and checks that the server transcribes both, with the words said and none of them in the log. `cargo test --features stt -- --ignored hears` with `TG_MCP_STT_TEST_MODEL`, `TG_MCP_STT_TEST_VOICE` and `TG_MCP_STT_TEST_ROUND` runs the model on your own files and prints the text and the time.
