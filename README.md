# lofi-tray

Endless lofi music for focus and study, synthesised on your PC. It is a Windows tray app written in Rust, with no window, samples or network access.

Each tune gets its own key, tempo, chord progressions, groove, instruments, melodies and song structure, lasts 2 to 3 minutes, and leads into the next one. Recent tunes are remembered so their progressions, instruments and grooves are not repeated straight away.

## Install

You need [Rust](https://rustup.rs).

```
cargo install --locked --git https://github.com/shuaiyuancn/lofi-tray
lofi-tray
```

## Use

Music starts when the app starts. Left-click the tray icon to pause or play. Windows 11 may put the icon behind the `^` arrow on the taskbar.

Right-click for the menu:

- Play/Pause and Next tune
- Mood: Focus, Chill or Sleepy
- Volume
- Vinyl crackle and Rain
- Start with Windows
- Quit

Settings are stored in `HKCU\Software\LofiTray`.

## Resource use

Measured on one Windows 11 PC: a 0.5 MB exe, about 2.5 MB of private memory (19 MB working set including shared Windows DLLs), and 1 to 3% of one CPU core while playing. While paused it closes the audio device and uses no CPU.

## Development

```
cargo test
cargo run --release -- --render out.wav 240 1 focus
```

`--render` writes a WAV file without opening the tray app. Its arguments are the output path, length in seconds, seed, and mood.

The engine is in `src/engine.rs`, note generation in `src/composer.rs`, and the instruments in `src/synth.rs`.

## License

MIT
