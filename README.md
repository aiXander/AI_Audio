# AI_Audio

Creative hacking on open AI audio models: style transfer, latent morphing, codec surgery, LoRA finetunes. Current focus is **Stable Audio 3** and its SAME-L codec.

| Folder | What |
|---|---|
| `stable-audio-3/` | submodule: fork of [Stability-AI/stable-audio-3](https://github.com/Stability-AI/stable-audio-3) |
| `underfit/` | submodule: fork of [dada-bots/underfit](https://github.com/dada-bots/underfit), SA3 LoRA training dashboard |
| `sa3lab/` | our own SA3 tools: the studio web UI (Studio · Library · Composer · Arranger) and quality benchmarks |

Weights, datasets and renders are not in git (`models/`, `audio-data/`, `outputs/`).

## The studio

`sa3lab/studio` runs SA3 locally (MLX on Apple Silicon) behind one web app with four tabs. The goal is an AI-native Ableton: a time-based composition tool with SA3's diffusion model underneath.

**Studio**: the generator. Prompt (or *Promptless*, which samples SA3's conditioning space instead), model, codec, seed, length, steps and CFG on the left, plus LoRA adapters, audio → audio and inpainting. Renders stack up on the right with their spectrogram, a 0-10 score, star, tags and measured BPM, and can be extended, opened in the DJ view or sent to the Composer. Renders can run locally or on a remote GPU box.

![Studio: prompt and sampling settings on the left, scored renders with spectrograms on the right](docs/img/studio.webp)

**Composer**: arrange renders into a piece. Tracks hold clips from the Library; the *Rewrite* lane is a per-frame strength curve (0 keeps the audio, 1 regenerates it) and the *Conditioning* lane sets what SA3 is prompted with along the timeline. Each render of the section lands as a new take underneath, to audition and compare.

![Composer: two tracks of clips, the Rewrite and Conditioning lanes, and three rendered takes](docs/img/composer.webp)

**Library**: every render with its spectrogram, score, BPM, key and source folder, read from the JSON sidecar saved next to each clip. Sort, search, and send a clip to the Composer with *Add*; *Map* lays the clips out by sound similarity (SAME-L latent fingerprints). The filter bar narrows it by tag, BPM range, key, minimum score, folder, source and LoRA.

![Library with filters open: score ≥ 5 leaves 19 of 55 renders](docs/img/library-filters.webp)

## Clone

```bash
git clone --recurse-submodules https://github.com/aiXander/AI_Audio.git
cd AI_Audio
git submodule foreach 'git checkout main'   # submodules clone detached; put them on a branch before committing

# one-time, so you can pull upstream updates and push over SSH
( cd stable-audio-3 && git remote add upstream https://github.com/Stability-AI/stable-audio-3.git \
    && git remote set-url --push upstream DISABLED && git remote set-url origin git@github.com:aiXander/stable-audio-3.git )
( cd underfit && git remote add upstream https://github.com/dada-bots/underfit.git \
    && git remote set-url --push upstream DISABLED && git remote set-url origin git@github.com:aiXander/underfit.git )
```

## Sync between machines

```bash
# after editing code inside a submodule
cd stable-audio-3 && git commit -am "..." && git push && cd ..
git commit -am "Bump stable-audio-3" && git push

# on the other machine (keeps each submodule on its main branch, ready to edit)
git pull && git submodule foreach 'git checkout main && git pull'
```

Pull upstream updates into a fork: `cd stable-audio-3 && git fetch upstream && git merge upstream/main`.
