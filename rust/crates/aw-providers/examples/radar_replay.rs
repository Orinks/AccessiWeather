//! Print the shared radar description for places, from live data or an
//! archived NOAA scan. Every request is logged with its size.
//!
//! cargo run -p aw-providers --example radar_replay -- 2026-11-28T18:44:00Z
//! cargo run -p aw-providers --example radar_replay -- live "New York,40.7128,-74.006,US"
use aw_core::model::Location;
use aw_providers::http::{HttpClient, HttpError, ReqwestClient};
use aw_providers::radar::{
    self,
    shared::{self, Clock, ScanCache, ScanContext, Units},
};
use std::sync::atomic::AtomicBool;

struct Logged(ReqwestClient);
impl HttpClient for Logged {
    fn get_json(&self, url: &str) -> Result<serde_json::Value, HttpError> {
        self.0.get_json(url)
    }
    fn get_binary(&self, url: &str, limit: usize) -> Result<Vec<u8>, HttpError> {
        let started = std::time::Instant::now();
        let result = self.0.get_binary(url, limit);
        match &result {
            Ok(b) => eprintln!("GET {url} -> {} bytes in {:?}", b.len(), started.elapsed()),
            Err(e) => eprintln!("GET {url} -> error: {e}"),
        }
        result
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let clock = match args.next().as_deref() {
        None | Some("live") => Clock::Live,
        Some(at) => Clock::Archived(at.parse().expect("UTC time like 2026-11-28T18:44:00Z")),
    };
    let mut places: Vec<Location> = args
        .map(|spec| {
            let f: Vec<&str> = spec.split(',').collect();
            let mut l = Location::new(f[0], f[1].parse().unwrap(), f[2].parse().unwrap());
            if let Some(cc) = f.get(3) {
                l = l.with_country(*cc);
            }
            l
        })
        .collect();
    if places.is_empty() {
        places = vec![
            Location::new("Michigan fixture point", 44.465, -85.055).with_country("US"),
            Location::new("Wyoming fixture point", 43.605, -105.225).with_country("US"),
        ];
    }
    let http = Logged(ReqwestClient::new().unwrap());
    let cache = ScanCache::default();
    let cancel = AtomicBool::new(false);
    let ctx = ScanContext {
        http: &http,
        clock,
        cancel: &cancel,
        cache: &cache,
    };
    let providers = radar::providers();
    for place in &mut places {
        place.timezone = Some(
            if place.longitude < -115. {
                "America/Los_Angeles"
            } else if place.longitude < -100. {
                "America/Denver"
            } else {
                "America/Detroit"
            }
            .into(),
        );
        println!(
            "== {} ({}, {})",
            place.name, place.latitude, place.longitude
        );
        let Some(provider) = shared::select(&providers, place) else {
            println!("{}", shared::Failure::OutsideCoverage.sentence());
            continue;
        };
        match provider.scan(&ctx, place) {
            Ok(report) => {
                println!(
                    "{}",
                    shared::describe(&report, place, Units::for_place(place), true)
                );
                for e in &report.echoes {
                    println!("  - {}", e.label(Units::for_place(place)));
                }
            }
            Err(e) => println!("{}", e.sentence()),
        }
    }
    eprintln!("cache entries: {}", cache.len());
}
