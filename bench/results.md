# Benchmarks

Measured 2026-12-16 with densify 0.1.0 and ffmpeg version 9.0.1-full_build-www.gyan.dev on 13th Gen Intel(R) Core(TM) i7-1360P (16 threads), Windows_NT x64; default settings (visual: distance 1.0, VMAF 95, which a chunk may miss by up to 0.5). A file whose output is not smaller is left unchanged and counted at its original size. Corpus: the Kodak suite (24 photos, as PNG and as JPEG) and three synthetic 10-second 720p clips, made by `node bench/corpus.mjs`. The clips are generated, so their savings say little about real footage.

**Photos**

| Set | Files | Mode | Before | After | Saved | Quality | Time |
|---|--:|---|--:|--:|--:|---|--:|
| Kodak, JPEG | 24 | exact | 2.0 MB | 1.8 MB | 10.4% | bit-exact | 1.4 s |
| Kodak, JPEG | 24 | visual | 2.0 MB | 1.8 MB | 10.4% | bit-exact | 7.8 s |
| Kodak, PNG | 24 | exact | 15.4 MB | 10.5 MB | 31.8% | pixel-exact | 54.9 s |
| Kodak, PNG | 24 | visual | 15.4 MB | 2.2 MB | 85.5% | SSIMULACRA2 ≥ 83.9 (mean 85.7) | 44.0 s |

**Video**

| Set | Files | Mode | Before | After | Saved | Quality | Time |
|---|--:|---|--:|--:|--:|---|--:|
| Synthetic 720p H.264 | 3 | exact | 44.4 MB | 44.4 MB | 0.0% | 3 of 3 left unchanged | 7.1 s |
| Synthetic 720p H.264 | 3 | visual | 44.4 MB | 30.8 MB | 30.5% | VMAF ≥ 94.8 (mean 94.8); 1 of 3 left unchanged | 188.6 s |
