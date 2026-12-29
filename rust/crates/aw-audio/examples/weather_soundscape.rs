//! Deterministic headphone audition. No network or devices. Pipe stdout
//! (stereo f32le at 44.1 kHz) to ffmpeg. Chapter times go to stderr.

use std::io::{self, Write};

use aw_audio::soundscape::{Levels, Renderer, Scene, RATE};
use aw_core::model::{CurrentConditions, WindDirection};
use chrono::{TimeZone, Utc};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut renderer = Renderer::new()?;
    let mut position = 0;
    // The city names are labels for simulated conditions only. Each change
    // of place includes a fade to silence. Within a city the layers evolve.
    let chapters = [
        (8, "Philadelphia", 12, "Clear sky", 0.0, 0.0),
        (16, "Philadelphia", 22, "Clear sky", 0.0, 0.0),
        (22, "Philadelphia", 22, "Windy", 27.0, 270.0),
        (24, "", 0, "", 0.0, 0.0),
        (31, "Seattle", 15, "Light rain", 9.0, 90.0),
        (
            41,
            "Seattle",
            15,
            "Thunderstorm with heavy rain",
            17.0,
            90.0,
        ),
        (43, "", 0, "", 0.0, 0.0),
        (51, "Duluth", 10, "Heavy snow", 0.0, 0.0),
        (58, "Duluth", 10, "Ice pellets", 0.0, 0.0),
        (60, "", 0, "", 0.0, 0.0),
    ];
    let mut level = Levels::default().percent();
    level[0] = 100;
    let date = |hour| Utc.with_ymd_and_hms(2026, 12, 29, hour, 0, 0).unwrap();
    for (end, location, hour, condition, mph, from) in chapters {
        let scene = if location.is_empty() {
            Scene::default()
        } else {
            let current = CurrentConditions {
                condition: Some(condition.into()),
                sunrise_time: Some(date(7).fixed_offset()),
                sunset_time: Some(date(17).fixed_offset()),
                wind_speed_mph: Some(mph),
                wind_direction: Some(WindDirection::Degrees(from)),
                ..Default::default()
            };
            let scene =
                Scene::from_current(&current, date(hour), date(hour)).ok_or("missing scene")?;
            eprintln!(
                "{:05.2} s  Simulated {location}, {} ({condition})",
                position as f32 / RATE as f32,
                scene.description()
            );
            scene
        };
        renderer.update(scene, Levels::from_percent(level))?;
        while position < end * RATE {
            for frame in renderer.render()? {
                if position >= 60 * RATE {
                    break;
                }
                for sample in frame {
                    output.write_all(&sample.to_le_bytes())?;
                }
                position += 1;
            }
        }
    }
    output.flush()?;
    Ok(())
}
