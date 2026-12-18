# Studio

Compose music in [Ambyte](https://github.com/ambyte-lang/ambyte) and render audio in a host of your choice. Studio publishes three pure Ambyte lawpacks and a Rust audio library. Neither requires Desk.

## Start with an Ambyte program

- [Compose a track](lawpacks/synth/track.ambyte) with `studio.synth@1`. A track carries up to eight patches and 64 notes, plus tempo, delay and reverb settings.
- [Design a voice](lawpacks/instrument/sub-pad.ambyte) with `studio.instrument@1`. The instrument description includes FM, LFO, filter and envelope parameters.
- [Choose a mood](lawpacks/ambient/mood.ambyte) with `studio.ambient@1`. The resulting preset controls a background synthesizer.

Each example pins its lawpack by manifest digest. The matching application and lawpack JSON files sit beside the example. These coordinates have new identities. Keep the original bundles for programs pinned to earlier coordinates.

To check all three programs, point the checker at an Ambyte toolchain directory containing the `amblicit` executable and a compatible `provider/` for `echo.dpo@1`. Use Node.js 22 or later.

```sh
node scripts/check.mjs "$AMBYTE_TOOLCHAIN"
```

The checker builds each lawpack in a temporary directory, compares its manifest with the source import and compiles the example. It leaves the toolchain untouched.

## Render a WAV

Run the Rust example from the repository root. It writes ten seconds of stereo PCM to standard output.

```sh
cargo run --locked --example ambient > ambient.wav
```

The `studio-dsp` crate also provides `track::render_track_frames` for polyphonic tracks and `jam::JamSession` for live patterns. Keep the same session across bars to preserve sustained voices. Waveform IDs 0 through 5 select melodic voices. IDs 6 through 9 select kick, snare, hat and rim.

Hosts handle admission, conversion from Ambyte values to renderer parameters, persistence and playback. Compiling an example performs none of these operations. A host must supply its own mapping for extended instrument parameters.

Run `cargo test --locked` to check the renderer. See [LICENSE](LICENSE) and [NOTICE](NOTICE) for Apache-2.0 terms and provenance.
