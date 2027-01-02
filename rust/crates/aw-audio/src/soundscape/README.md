# Weather Soundscape

Choose **Tools > Weather Soundscape** in the desktop app. The
[user manual](../../../../../docs/user_manual.md#listen-to-the-weather)
covers playback and keyboard access. The mixer is independent of event packs
and spoken forecasts. Only volume settings persist.

## How it works

- The app reads the latest completed fetch for the exact saved name and
  coordinates. It makes no additional network requests. A missing, incomplete,
  stale, cached or failed current report stops playback. The 30-minute limit
  measures time since the fetch because the common model lacks a station
  timestamp for every provider.
- `scene.rs` accepts explicit wind in mph or km/h and a direction in degrees
  or on the 16-point compass. Wind without a direction is diffuse.
  Precipitation needs a recognized current description, a current type with
  a positive amount, or a positive snowfall rate. Snow depth, severe risk,
  forecasts and warning text do not trigger weather. Thunder requires a
  current thunder report. Day and night use the selected place's sunrise
  and sunset for the same local date.
- `synth.rs` generates the entire scene in real time. Filtered noise, gusts,
  irregular calls, individual impacts and a delayed low rumble are original
  synthesized effects. There are no recorded weather loops. The nature sounds
  are illustrative and make no claim about local species or the season.
- `hrtf.rs` uses three ambient sources and one wind source, each convolved
  with measured head-related impulse responses. Headphones are recommended.
  The listener faces north. The bearing is where wind comes from. This is a
  fixed listener with generic measurements, without head tracking.
- `playback.rs` feeds AccessiWeather's selected Rodio output through a bounded
  stereo queue. Synthesis and filter changes run on a worker. The audio
  callback consumes pairs and applies a short fade for stop and foreground
  priority. Device changes discard the old queue. Losing the UI heartbeat
  for five seconds stops playback.
- Foreground sounds and system speech queues, radio playback and modal menu
  actions take priority. Toasts and alert popups request an eight-second hold.
  App-initiated external screen reader speech gets a time estimate because
  completion is unavailable. Independent navigation by an external reader
  cannot be detected here. The mixer has separate master and layer volumes.

## Processing and licenses

The HRTF implementation adapts
[Hearken's hearken-audio](https://github.com/orinks-games/hearken/blob/6ca2067b8fbbb7f355601f67735e3a58202d4f97/crates/hearken-audio/src/acoustic/hrtf.rs)
at commit `6ca2067b8fbbb7f355601f67735e3a58202d4f97`. It uses the same
normalized SOFA lookup, `sofar` 0.4.2 DSP renderer, listener coordinate
conversion, 64-frame partitions and 128-frame filter crossfades at 44.1 kHz.
The worker owns all four filters and renderers. AccessiWeather's existing
output selection and Rodio host replace the game-specific Kira callback.
The biquad and filtered-noise techniques also draw on Hearken's
`hearken-audio/src/acoustic/filters.rs` and `hearken-synth/src/builtin.rs`.

The [KEMAR data and provenance](hrtf/README.md) are unchanged from that
revision. The data are credited to Bill Gardner and Keith Martin, MIT Media
Lab, 1994, with SOFA conversion credited to Piotr Majdak and the SOFA
conventions project. The [Hearken MIT license](hrtf/HEARKEN-LICENSE-MIT),
[sofar MIT license](hrtf/SOFAR-LICENSE-MIT), [notices](hrtf/SOFAR-NOTICE),
and the BSD 3-Clause licenses of [libmysofa](hrtf/LIBMYSOFA-LICENSE-BSD-3) and
[kdtree](hrtf/KDTREE-LICENSE-BSD-3) are bundled and available from **Audio credits**.

## Reproduce the audition

From `rust/`, run in a shell with a binary-safe pipe and FFmpeg installed.

```sh
cargo run --quiet -p aw-audio --example weather_soundscape | \
  ffmpeg -n -f f32le -ar 44100 -ac 2 -i - -c:a pcm_s16le soundscape.wav
```

The example sends the same renderer's samples to stdout and scene labels to
stderr. Its master is 100% for export. The app defaults to 35%. All places
and reports in the example are simulated. Each location change fades out
before the next location starts.

| Start | Place | Simulated report |
| --- | --- | --- |
| 0:00 | Philadelphia | Clear day |
| 0:08 | Philadelphia | Clear night |
| 0:16 | Philadelphia | West wind, 27 mph |
| 0:24 | Seattle | Light rain, east wind, 9 mph |
| 0:31 | Seattle | Heavy rain, east wind, 17 mph and distant thunder |
| 0:43 | Duluth | Heavy snow |
| 0:51 | Duluth | Ice pellets |

Use `cargo test --workspace soundscape` for the renderer and desktop tests.
The provider tests also exercise failure, disk fallback and location checks.
For a device check, run the desktop app with `--offline` and two sample
saved locations. Verify silence on startup, keyboard Play and Stop, zero
master, background playback, switching places, modal interruption and exit.
