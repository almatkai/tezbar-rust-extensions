# Video Downloader

Native Tezbar process port of the [Raycast Video Downloader](https://www.raycast.com/vimtor/video-downloader) extension. Requires Tezbar 0.3.0-beta.24 or later and local yt-dlp, FFmpeg and FFprobe. Configure the download folder and any executable overrides in Extension Preferences.

The **Download Video** command loads metadata, offers compatible video and audio formats (including MP3), and supports selectable audio dubs and playlist opt-in. The command displays progress and packaging status while its download runs. Select **Cancel Download** to stop it. A completed download can be revealed in Finder or Explorer and copied to the clipboard as a file or a path.

Each download takes place in a private staging directory inside the selected download folder. yt-dlp receives a fixed relative output template. The extension validates each reported file, generates a literal filename, and publishes it without overwriting existing entries. The download destination must support hard links. An existing regular file with the same filename is kept and counted as already present. The upstream download may resume partial media and avoid some repeated transfers. This port removes its private staging directory on cancellation and detects collisions after transfer.

## Compatibility

- The pinned Raycast source is commit `886cbd73fe377ad1d8f0c17083e6cd4c96748a33`, tree `c0a493e3d5d0b3cba29360cc4fd3f5d4e31582ea`. The only launcher command is `index`.
- Raycast also declares the `download-video` and `extract-transcript` AI tools. Rust helpers live in `src/tools.rs`. Tezbar's process protocol has no equivalent registration for them.
- The clipboard and selected-text URL options use Tezbar host services. The browser-tab bridge requires a Raycast host and is unavailable here. Library installation and updates invoke Homebrew or Winget. The tests use mock providers for platform effects.
- macOS downloads use a dedicated process group for yt-dlp and FFmpeg. The Windows implementation uses taskkill with tree mode and has no native verification in the beta.24 review. Live provider behavior, browser cookie access, and GUI effects are outside the synthetic verification.

## Local verification

On Apple Silicon, build the standalone crate with Cargo 1.98.1 and run the locked tests. Run `scripts/protocol-smoke.py` against the production executable with explicit `--ffmpeg` and `--ffprobe` paths. Pass `--ytdlp` to also exercise real yt-dlp and FFmpeg against generated media served on loopback. The smoke script records JSON Lines frames from the process and its mock host. The package script verifies the embedded upstream Git tree, assets and license hashes before packaging.
