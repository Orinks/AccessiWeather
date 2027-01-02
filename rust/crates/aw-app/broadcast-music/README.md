# Local Broadcast music

The original **Breaks in the Clouds** stays in `../breaks-in-the-clouds.ogg`. The three additional instrumental loops here were composed for Local Broadcast. All notes, percussion, spatial effects and timbres were synthesized locally. No recordings or third-party sample packs were used in these three tracks.

| Selection | Arrangement | Tempo | Loop |
| --- | --- | --- | --- |
| Harbor Walk | Electric piano, mallets, bass and hand percussion | 90 BPM | 16 bars |
| Blue Hour | Sustained pads and soft bell tones | 72 BPM | 16 bars |
| Signal Path | Syncopated synth, bass and drum machine | 112 BPM | 20 bars |

Note tails, room reflections and delays wrap around the loop. Each file is stereo Vorbis at 32 kHz and approximately −16.2 LUFS integrated, close to the original track. The app embeds these files at compile time. No runtime download or synthesis tool is required for music playback.

Run `cargo test --workspace broadcast` from `rust/` to check decoding, repetition through the mixer, ducking, track changes, mute and saved settings. To check a loop in the app, choose **View > Local Broadcast**, Alt+B and a track, set the voice to zero with Alt+V, enable music with Alt+E if muted and start continuous playback with Alt+C. Try another track while listening. Alt+S stops playback.
