//! Parity with the Python app: outputs recorded by `rust/tools/golden/services.py`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aw_core::settings::AppConfig;
use aw_core::Location;
use aw_notify::ActivationRequest;
use aw_services::import_export;
use aw_services::onboarding::{self, Buttons, Facts, Icon, Onboarding, Response, Step};
use aw_services::report_issue;
use aw_services::startup::{self, Platform, StartupManager};
use aw_services::update::{self, format_release_notes};
use aw_services::update_integrity::{find_checksum_asset, parse_checksum_file};
use aw_services::update_restart;
use serde_json::{json, Value};

fn golden(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/golden/services")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn releases() -> Vec<Value> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/services/github_releases.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn opt(v: &Value) -> Option<&str> {
    v.as_str()
}

#[test]
fn version_comparison_and_tags() {
    let g = golden("updates.json");
    for case in g["versions"].as_array().unwrap() {
        let release = json!({"tag_name": case["tag"]});
        assert_eq!(
            update::is_update_available(
                &release,
                s(&case["current_version"]),
                opt(&case["current_nightly_date"])
            ),
            case["available"].as_bool().unwrap(),
            "{case}"
        );
    }
    for (tag, info) in g["tags"].as_object().unwrap() {
        let release = json!({"tag_name": tag});
        assert_eq!(
            update::parse_nightly_date(tag).as_deref(),
            opt(&info["nightly_date"]),
            "{tag}"
        );
        assert_eq!(
            update::is_nightly_release(&release),
            info["is_nightly"].as_bool().unwrap()
        );
        let (identifier, nightly) = update::release_identifier(&release);
        assert_eq!(identifier, s(&info["identifier"]), "{tag}");
        assert_eq!(nightly, info["type"] == "nightly");
    }
    for case in g["commit_hashes"].as_array().unwrap() {
        assert_eq!(
            update::parse_commit_hash(s(&case["notes"])).as_deref(),
            opt(&case["hash"]),
            "{}",
            case["notes"]
        );
    }
}

/// Python's `platform.system()` name as `std::env::consts::OS`.
fn rust_os(system: &str) -> &'static str {
    match system {
        "Windows" => "windows",
        "Darwin" => "macos",
        _ => "linux",
    }
}

#[test]
fn channel_selection_on_recorded_releases() {
    let g = golden("updates.json");
    let recorded = releases();
    for case in g["selection"].as_array().unwrap() {
        let channel = s(&case["channel"]);
        let current = s(&case["current_version"]);
        let nightly = opt(&case["current_nightly_date"]);
        let selected = update::select_latest_release(&recorded, channel)
            .map(|r| r["tag_name"].as_str().unwrap());
        assert_eq!(selected, opt(&case["selected_tag"]), "{case}");

        let info =
            update::update_from_releases(&recorded, current, nightly, channel, false, "windows");
        let expected = &case["update"];
        match info {
            None => assert!(expected.is_null(), "{case}"),
            Some(info) => {
                assert_eq!(info.version, s(&expected["version"]));
                assert_eq!(info.is_nightly, expected["is_nightly"].as_bool().unwrap());
                assert_eq!(
                    info.is_prerelease,
                    expected["is_prerelease"].as_bool().unwrap()
                );
                assert_eq!(info.commit_hash.as_deref(), opt(&expected["commit_hash"]));
                assert_eq!(info.release_notes, s(&expected["release_notes"]));
                assert_eq!(info.artifact_name, s(&expected["artifact_name"]));
                assert_eq!(info.download_url, s(&expected["download_url"]));
                assert!(info.release.is_some());
            }
        }
    }
    let synthetic = g["synthetic_releases"].as_array().unwrap();
    for (channel, tag) in g["synthetic_selection"].as_object().unwrap() {
        let selected =
            update::select_latest_release(synthetic, channel).map(|r| r["tag_name"].clone());
        assert_eq!(selected.as_ref(), Some(tag), "{channel}");
    }
}

#[test]
fn release_notes_and_checksums() {
    let g = golden("updates.json");
    for case in g["release_notes"].as_array().unwrap() {
        assert_eq!(
            format_release_notes(s(&case["raw"])),
            s(&case["formatted"]),
            "{}",
            case["raw"]
        );
    }
    for case in g["checksum_parse"].as_array().unwrap() {
        let parsed = parse_checksum_file(s(&case["content"]), s(&case["artifact"]))
            .map(|(algo, hash)| json!([algo, hash]));
        assert_eq!(parsed.unwrap_or(Value::Null), case["result"], "{case}");
    }
    for case in g["checksum_find"].as_array().unwrap() {
        let assets: Vec<Value> = case["assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| json!({"name": n}))
            .collect();
        let found = find_checksum_asset(&json!({"assets": assets}), s(&case["artifact"]))
            .map(|a| a["name"].clone());
        assert_eq!(found.unwrap_or(Value::Null), case["found"], "{case}");
    }
}

#[test]
fn asset_selection_matches_python() {
    let g = golden("updates.json");
    for case in g["asset_selection"].as_array().unwrap() {
        let assets: Vec<Value> = case["assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| json!({"name": n}))
            .collect();
        let release = json!({"assets": assets});
        let picked = update::select_asset(
            &release,
            case["portable"].as_bool().unwrap(),
            rust_os(s(&case["system"])),
        )
        .map(|a| a["name"].clone());
        // Python's first-asset fallback is deliberately not ported.
        let expected = if case["fallback"].as_bool().unwrap() {
            Value::Null
        } else {
            case["selected"].clone()
        };
        assert_eq!(picked.unwrap_or(Value::Null), expected, "{case}");
    }
}

#[test]
fn restart_plans_match_python() {
    let g = golden("updates.json");
    let running = Path::new("/home/u/AccessiWeather.AppImage");
    for case in g["restart_plans"].as_array().unwrap() {
        let plan = update_restart::plan_restart(
            Path::new(s(&case["update_path"])),
            case["portable"].as_bool().unwrap(),
            rust_os(s(&case["system"])),
            case["appimage"].as_bool().unwrap().then_some(running),
        )
        .unwrap();
        let kind = match plan.kind {
            update_restart::RestartKind::Portable => "portable",
            update_restart::RestartKind::WindowsInstaller => "windows_installer",
            update_restart::RestartKind::MacosScript => "macos_script",
            update_restart::RestartKind::AppImageScript => "appimage_script",
            update_restart::RestartKind::Unsupported => "unsupported",
        };
        assert_eq!(kind, s(&case["kind"]), "{case}");
        if let Some(script) = plan.script_path.filter(|_| kind != "portable") {
            std::fs::remove_dir_all(script.parent().unwrap()).unwrap();
        }
    }
    let a = &g["appimage_script"];
    assert_eq!(
        update_restart::build_appimage_update_script(
            Path::new(s(&a["update_path"])),
            Path::new(s(&a["appimage_path"])),
            a["pid"].as_u64().unwrap() as u32,
        ),
        s(&a["text"])
    );
}

#[test]
fn restart_scripts() {
    let g = golden("updates.json");
    for case in g["macos_scripts"].as_array().unwrap() {
        assert_eq!(
            update_restart::build_macos_update_script(
                Path::new(s(&case["update_path"])),
                Path::new(s(&case["app_path"])),
                case["pid"].as_u64().unwrap() as u32,
            ),
            s(&case["text"])
        );
    }
    // Windows paths only render with backslashes on Windows.
    if cfg!(windows) {
        let p = &g["portable_script"];
        assert_eq!(
            update_restart::build_portable_update_script(
                Path::new(s(&p["zip_path"])),
                Path::new(s(&p["target_dir"])),
                Path::new(s(&p["exe_path"])),
                p["pid"].as_u64().unwrap() as u32,
            ),
            s(&p["text"])
        );
    }
}

fn manager(exe: &str, platform: Platform) -> StartupManager {
    StartupManager {
        platform,
        executable: PathBuf::from(exe),
        ..StartupManager::new()
    }
}

#[test]
fn startup_entries() {
    let g = golden("startup.json");
    for case in g["list2cmdline"].as_array().unwrap() {
        let args: Vec<String> = serde_json::from_value(case["args"].clone()).unwrap();
        assert_eq!(startup::list2cmdline(&args), s(&case["command"]));
    }
    for case in g["desktop_entries"].as_array().unwrap() {
        let m = manager(s(&case["executable"]), Platform::Linux);
        assert_eq!(m.linux_desktop_entry(), s(&case["text"]));
    }
    for case in g["plists"].as_array().unwrap() {
        let m = manager(s(&case["executable"]), Platform::MacOs);
        assert_eq!(m.macos_plist(), s(&case["text"]));
    }
    for case in g["windows_run_commands"].as_array().unwrap() {
        let m = manager(s(&case["executable"]), Platform::Windows);
        assert_eq!(m.windows_run_command(), s(&case["command"]));
    }
}

#[test]
fn activation_tokens_and_handoff() {
    let g = golden("activation.json");
    for case in g["tokens"].as_array().unwrap() {
        let kind = aw_notify::ActivationKind::parse(s(&case["kind"])).unwrap();
        let req = ActivationRequest::new(kind, opt(&case["alert_id"]).map(String::from)).unwrap();
        assert_eq!(req.serialize(), s(&case["token"]));
        assert_eq!(req.to_json(), s(&case["handoff"]));
        assert_eq!(
            ActivationRequest::from_json(s(&case["handoff"])),
            Some(req.clone())
        );
        assert_eq!(ActivationRequest::from_argv([req.serialize()]), Some(req));
    }
    for case in g["argv"].as_array().unwrap() {
        let argv: Vec<String> = serde_json::from_value(case["argv"].clone()).unwrap();
        let got = ActivationRequest::from_argv(&argv)
            .map(|r| json!({"kind": r.kind.as_str(), "alert_id": r.alert_id}));
        assert_eq!(got.unwrap_or(Value::Null), case["request"], "{case}");
    }
    for case in g["window_titles"].as_array().unwrap() {
        assert_eq!(
            aw_services::single_instance::is_accessiweather_window_title(s(&case["title"])),
            case["match"].as_bool().unwrap(),
            "{case}"
        );
    }
}

fn location_state(config: &AppConfig) -> Value {
    Value::Array(
        config
            .locations
            .iter()
            .map(|l| json!({"name": l.name, "latitude": l.latitude, "longitude": l.longitude, "country_code": l.country_code}))
            .collect(),
    )
}

fn assert_json_eq(a: &Value, b: &Value, context: &str) {
    // Numbers compare by value (Python writes 40.0, serde may read 40).
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => assert_eq!(x.as_f64(), y.as_f64(), "{context}"),
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{context}: {a} vs {b}");
            for (x, y) in x.iter().zip(y) {
                assert_json_eq(x, y, context);
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            let xk: Vec<_> = x.keys().collect();
            let mut yk: Vec<_> = y.keys().collect();
            let mut xs = xk.clone();
            xs.sort();
            yk.sort();
            assert_eq!(xs, yk, "{context}");
            for k in xk {
                assert_json_eq(&x[k], &y[k], &format!("{context}.{k}"));
            }
        }
        _ => assert_eq!(a, b, "{context}"),
    }
}

/// The goldens were recorded when "both" was the default `temperature_unit`;
/// a config that never set it now loads as "auto".
fn unit_default(key: &str, expected: &Value, input: &str) -> Value {
    if key == "temperature_unit" && expected == "both" && !input.contains("temperature_unit") {
        json!("auto")
    } else {
        expected.clone()
    }
}

#[test]
fn settings_and_locations_export_documents() {
    let g = golden("import_export.json");
    let config = AppConfig::from_json(&g["config"].to_string()).unwrap();
    let mut doc = import_export::settings_export(&config, "now");
    assert_eq!(doc["exported_at"], "now");
    doc.as_object_mut().unwrap().remove("exported_at");
    // Rust-only settings are not in the Python-generated fixture.
    let exported = doc["settings"].as_object_mut().unwrap();
    assert_eq!(
        exported.remove("alert_notifications_all_locations"),
        Some(json!(false))
    );
    assert_eq!(exported.remove("location_search_country"), Some(json!("")));
    assert_eq!(
        exported.remove("show_local_official_readings"),
        Some(json!(true))
    );
    assert_eq!(
        exported.remove("show_personal_weather_stations"),
        Some(json!(false))
    );
    assert_eq!(exported.remove("air_quality_index"), Some(json!("auto")));
    assert_eq!(exported.remove("pollen_source"), Some(json!("auto")));
    assert_eq!(
        exported.remove("air_quality_alerts_enabled"),
        Some(json!(false))
    );
    assert_eq!(
        exported.remove("air_quality_alert_threshold_us"),
        Some(json!("unhealthy_for_sensitive_groups"))
    );
    assert_eq!(
        exported.remove("air_quality_alert_threshold_european"),
        Some(json!("poor"))
    );
    assert_eq!(
        exported.remove("pressure_change_alerts_enabled"),
        Some(json!(false))
    );
    assert_eq!(
        exported.remove("pressure_change_alert_direction"),
        Some(json!("both"))
    );
    assert_eq!(
        exported.remove("pressure_change_alert_threshold_mb"),
        Some(json!(4.0))
    );
    assert_eq!(
        exported.remove("pressure_change_alert_hours"),
        Some(json!(3))
    );
    for key in [
        "notify_spc_mcd",
        "notify_wpc_mpd",
        "notify_spc_outlook_upgrade",
        "notify_wpc_ero_upgrade",
    ] {
        assert_eq!(exported.remove(key), Some(json!(false)));
    }
    // API keys, the Rust-only ones included, never leave the keyring.
    assert!(!exported.contains_key("openaq_api_key"));
    assert!(!exported.contains_key("google_pollen_api_key"));
    assert!(!exported.contains_key("atmospore_api_key"));
    let mut with_key = config.clone();
    with_key.settings.openaq_api_key = "secret".into();
    with_key.settings.google_pollen_api_key = "gsecret".into();
    with_key.settings.atmospore_api_key = "asecret".into();
    let keyed = import_export::settings_export(&with_key, "now");
    assert!(keyed["settings"].get("openaq_api_key").is_none());
    assert!(keyed["settings"].get("google_pollen_api_key").is_none());
    assert!(keyed["settings"].get("atmospore_api_key").is_none());
    if !g["config"]["settings"]
        .as_object()
        .is_some_and(|m| m.contains_key("temperature_unit"))
    {
        assert_eq!(exported["temperature_unit"], "auto");
        exported.insert("temperature_unit".into(), json!("both"));
    }
    assert_json_eq(&doc, &g["settings_export"], "settings export");
    let mut doc = import_export::locations_export(&config, "now");
    doc.as_object_mut().unwrap().remove("exported_at");
    assert_json_eq(&doc, &g["locations_export"], "locations export");
}

#[test]
fn imports_match_python() {
    let g = golden("import_export.json");
    let dir = tempfile::tempdir().unwrap();
    let config_file = dir.path().join("accessiweather.json");
    for method in ["import_locations", "import_settings"] {
        for (i, case) in g[method].as_array().unwrap().iter().enumerate() {
            let mut config = AppConfig::default();
            config
                .locations
                .push(Location::new("Existing Location", 30.0, -90.0));
            let path = dir.path().join(format!("{method}{i}.json"));
            let text = if case["input"] == "<invalid json>" {
                "invalid json content".to_string()
            } else {
                case["input"].to_string()
            };
            std::fs::write(&path, text).unwrap();
            let ok = if method == "import_locations" {
                import_export::import_locations(&mut config, &path, &config_file)
            } else {
                import_export::import_settings(&mut config, &path, Some(&config_file))
            };
            let context = format!("{method} {}", case["input"]);
            assert_eq!(ok, case["result"].as_bool().unwrap(), "{context}");
            assert_json_eq(&location_state(&config), &case["locations"], &context);
            if let Some(expected) = case["settings"].as_object() {
                let settings = serde_json::to_value(&config.settings).unwrap();
                for (key, value) in expected {
                    let value = &unit_default(key, value, &case["input"].to_string());
                    assert_json_eq(&settings[key], value, &format!("{context} {key}"));
                }
            }
        }
    }
}

#[test]
fn portable_copy_checks() {
    let g = golden("portable_copy.json");
    let dir = tempfile::tempdir().unwrap();
    for case in g["precheck"].as_array().unwrap() {
        let installed = dir.path().join("installed").join(s(&case["installed"]));
        if let Some(files) = case["files"].as_object() {
            std::fs::create_dir_all(&installed).unwrap();
            for (name, content) in files {
                std::fs::write(installed.join(name), s(content)).unwrap();
            }
        }
        let got = import_export::check_installed_config(&installed);
        assert_eq!(got.is_ok(), case["ok"].as_bool().unwrap(), "{case}");
        assert_eq!(got.err(), opt(&case["reason"]), "{case}");
    }
    let installed = dir.path().join("installed").join("ok");
    for (i, case) in g["validation"].as_array().unwrap().iter().enumerate() {
        let portable = dir.path().join(format!("portable{i}"));
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::write(
            portable.join("accessiweather.json"),
            case["portable"].to_string(),
        )
        .unwrap();
        let got = import_export::validate_portable_copy(&installed, &portable);
        assert_eq!(got.is_ok(), case["valid"].as_bool().unwrap(), "{case}");
        let messages = got.err().unwrap_or_default();
        assert_eq!(json!(messages), case["messages"], "{case}");
        let summary = import_export::portable_copy_summary(&portable).unwrap();
        assert_eq!(json!(summary), case["summary"], "{case}");
    }
    let copy_to = dir.path().join("copy");
    assert_eq!(
        import_export::copy_installed_config(&installed, &copy_to).unwrap(),
        ["accessiweather.json"]
    );
    assert!(import_export::validate_portable_copy(&installed, &copy_to).is_ok());
}

#[test]
fn report_issue_url_and_system_info() {
    let g = golden("report_issue.json");
    let info = &g["system_info"];
    let text = report_issue::format_system_info(
        s(&info["app_version"]),
        s(&info["os_system"]),
        s(&info["os_release"]),
        ("Python", s(&info["python"])),
    );
    assert_eq!(text, s(&info["text"]));
    assert_eq!(report_issue::ISSUE_URL, s(&g["issue_url"]));
    for case in g["urls"].as_array().unwrap() {
        let got = report_issue::build_issue_url(
            case["issue_type"].as_u64().unwrap() as usize,
            s(&case["title"]),
            s(&case["description"]),
            &text,
        );
        match got {
            Ok(url) => assert_eq!(url, s(&case["url"])),
            Err(message) => assert_eq!(
                case["message_box"],
                json!([report_issue::TITLE_REQUIRED_TITLE, message])
            ),
        }
    }
}

/// Plays a recorded scenario against the state machine, performing each
/// step the way its documentation says the UI must, and logs the same
/// events the Python fakes recorded.
struct Driver<'a> {
    scenario: &'a Value,
    portable: bool,
    script: Vec<Value>,
    events: Vec<Value>,
    locations: usize,
    keyring: BTreeMap<String, String>,
    memory: BTreeMap<String, String>,
    imported_this_session: bool,
    units: (String, String),
}

impl<'a> Driver<'a> {
    fn new(scenario: &'a Value) -> Self {
        let keyring = scenario
            .get("keyring")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), s(v).to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            scenario,
            portable: scenario["portable"].as_bool().unwrap(),
            script: scenario["script"].as_array().unwrap().clone(),
            events: Vec::new(),
            locations: 0,
            keyring,
            memory: BTreeMap::new(),
            imported_this_session: false,
            units: ("auto".into(), "auto".into()),
        }
    }

    fn result(&self, name: &str) -> bool {
        self.scenario
            .get("results")
            .and_then(|r| r.get(name))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    fn has_key(&self, name: &str) -> bool {
        let store = if self.portable {
            &self.memory
        } else {
            &self.keyring
        };
        store.get(name).is_some_and(|v| !v.is_empty())
    }

    fn facts(&self) -> Facts {
        Facts {
            has_locations: self.locations > 0,
            keyring_available: self
                .scenario
                .get("keyring_available")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            has_openrouter_key: self.has_key("openrouter_api_key"),
            has_pirate_weather_key: self.has_key("pirate_weather_api_key"),
            portable_keys_imported_this_session: self.imported_this_session,
            temperature_unit: self.units.0.clone(),
            wind_speed_unit: self.units.1.clone(),
        }
    }

    fn next_answer(&mut self) -> Value {
        assert!(!self.script.is_empty(), "script ran out: {:?}", self.events);
        self.script.remove(0)
    }

    fn perform(&mut self, step: Step) -> Response {
        match step {
            Step::Dialog(d) => {
                let labels = match d.buttons {
                    Buttons::Ok => json!([]),
                    Buttons::YesNo(a, b) => json!([a, b]),
                    Buttons::YesNoCancel(a, b, c) => json!([a, b, c]),
                };
                let icon = match d.icon {
                    Icon::Information => "information",
                    Icon::Warning => "warning",
                    Icon::Error => "error",
                };
                self.events
                    .push(json!(["dialog", d.title, d.message, labels, icon]));
                if d.buttons == Buttons::Ok {
                    return Response::Ok;
                }
                match s(&self.next_answer()) {
                    "yes" => Response::Yes,
                    "no" => Response::No,
                    _ => Response::Cancel,
                }
            }
            Step::Secret { title, message } => {
                self.events.push(json!(["text", title, message]));
                match self.next_answer() {
                    Value::Object(m) => Response::Text(s(&m["text"]).to_string()),
                    _ => Response::Cancel,
                }
            }
            Step::ChooseFile { title, wildcard } => {
                self.events.push(json!(["file", title, wildcard]));
                match self.next_answer() {
                    Value::Object(m) => Response::File(Some(PathBuf::from(s(&m["file"])))),
                    _ => Response::File(None),
                }
            }
            Step::AddLocation => {
                self.events.push(json!(["add_location"]));
                self.locations += 1;
                Response::Done
            }
            Step::ImportSettings(path) => {
                self.events
                    .push(json!(["import_settings", path.to_str().unwrap()]));
                let ok = self.result("import_settings");
                if ok && self.scenario.get("settings_adds_location").is_some() {
                    self.locations += 1;
                }
                Response::Success(ok)
            }
            Step::ImportApiKeys { path, passphrase } => {
                self.events.push(json!([
                    "import_api_keys",
                    path.to_str().unwrap(),
                    passphrase
                ]));
                let ok = self.result("import_api_keys");
                if ok {
                    if let Some(keys) = self.scenario.get("bundle_keys").and_then(Value::as_object)
                    {
                        for (k, v) in keys {
                            let store = if self.portable {
                                &mut self.memory
                            } else {
                                &mut self.keyring
                            };
                            store.insert(k.clone(), s(v).to_string());
                        }
                    }
                    if self.portable {
                        self.imported_this_session = true;
                        self.events.push(json!([
                            "set_password",
                            "portable_bundle_passphrase",
                            passphrase
                        ]));
                        self.keyring
                            .insert("portable_bundle_passphrase".into(), passphrase.clone());
                        self.events
                            .push(json!(["export", "<config>/api-keys.keys", passphrase]));
                    }
                }
                Response::Success(ok)
            }
            // The units step is Rust-only: these scenario events were added
            // by hand, not recorded from the Python app.
            Step::Choose {
                title,
                message,
                choices,
                selection,
            } => {
                self.events
                    .push(json!(["choose", title, message, choices, selection]));
                match self.next_answer() {
                    Value::Object(m) => Response::Choice(m["choice"].as_u64().map(|i| i as usize)),
                    _ => Response::Choice(None),
                }
            }
            Step::SaveUnits {
                temperature_unit,
                wind_speed_unit,
            } => {
                self.events.push(json!(["update_settings", {
                    "temperature_unit": temperature_unit,
                    "wind_speed_unit": wind_speed_unit,
                }]));
                self.units = (temperature_unit.into(), wind_speed_unit.into());
                Response::Done
            }
            Step::OpenUrl(url) => {
                self.events.push(json!(["open_url", url]));
                Response::Done
            }
            Step::SaveApiKey { name, value } => {
                self.events.push(json!(["update_settings", {name: value}]));
                self.keyring.insert(name.into(), value);
                Response::Done
            }
            Step::OpenSettings { tab } => {
                self.events.push(json!(["open_settings", tab]));
                Response::Done
            }
            Step::WriteKeyBundle { keys, passphrase } => {
                for (k, v) in keys {
                    self.memory.insert(k.into(), v);
                }
                self.events
                    .push(json!(["export", "<config>/api-keys.keys", passphrase]));
                let ok = self.result("export");
                if ok {
                    self.imported_this_session = true;
                    self.events.push(json!([
                        "set_password",
                        "portable_bundle_passphrase",
                        passphrase
                    ]));
                }
                Response::Success(ok)
            }
            Step::Finished => unreachable!(),
        }
    }
}

#[test]
fn onboarding_scenarios_replay_like_python() {
    let g = golden("onboarding.json");
    for scenario in g["scenarios"].as_array().unwrap() {
        let mut driver = Driver::new(scenario);
        let mut wizard = Onboarding::new(driver.portable);
        let mut step = wizard.start(&driver.facts());
        while step != Step::Finished {
            let response = driver.perform(step);
            step = wizard.advance(response, &driver.facts());
        }
        driver
            .events
            .push(json!(["update_settings", {"onboarding_wizard_shown": true}]));
        driver.events.push(json!(["deferred_update_check"]));
        assert!(
            driver.script.is_empty(),
            "{}: unused answers",
            scenario["name"]
        );
        let expected = scenario["events"].as_array().unwrap();
        for (i, (got, want)) in driver.events.iter().zip(expected).enumerate() {
            assert_eq!(got, want, "{} event {i}", scenario["name"]);
        }
        assert_eq!(driver.events.len(), expected.len(), "{}", scenario["name"]);
    }
    for case in g["decisions"].as_array().unwrap() {
        assert_eq!(
            onboarding::should_show_onboarding(
                case["force_wizard"].as_bool().unwrap(),
                case["onboarding_wizard_shown"].as_bool().unwrap(),
                case["has_locations"].as_bool().unwrap(),
            ),
            case["show"].as_bool().unwrap(),
            "{case}"
        );
    }
    let hint = onboarding::portable_missing_keys_hint();
    for case in g["portable_hint"].as_array().unwrap() {
        let show = onboarding::should_show_portable_missing_keys_hint(
            case["portable"].as_bool().unwrap(),
            case["hint_shown"].as_bool().unwrap(),
            case["onboarding_will_show"].as_bool().unwrap(),
            case["bundle_exists"].as_bool().unwrap(),
            case["keys_imported_this_session"].as_bool().unwrap(),
        );
        assert_eq!(show, !case["dialog"].is_null(), "{case}");
        if show {
            let Buttons::YesNoCancel(a, b, c) = hint.buttons else {
                panic!()
            };
            assert_eq!(
                case["dialog"],
                json!([hint.title, hint.message, [a, b, c], "information"])
            );
        }
    }
}

/// `ConfigManager.load_config` on legacy and hand-edited files, recorded by
/// `rust/tools/golden/config_load.py`.
#[test]
fn config_loading_matches_python() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/golden/config_load/cases.json");
    let cases: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in cases.as_array().unwrap() {
        let name = s(&case["name"]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(aw_store::CONFIG_FILE_NAME);
        std::fs::write(&file, s(&case["input"])).unwrap();
        let channel = update::default_update_channel(opt(&case["build_tag"]));
        let (config, defaulted) = aw_store::load_config(&file, channel).unwrap();
        assert_eq!(defaulted, case["saved"].as_bool().unwrap(), "{name}");
        let got = serde_json::to_value(&config).unwrap();
        let want = &case["config"];
        // Python writes only the keys it knows; Rust also keeps unknown ones.
        for (key, value) in want["settings"].as_object().unwrap() {
            assert_json_eq(
                &got["settings"][key],
                &unit_default(key, value, s(&case["input"])),
                &format!("{name}.settings.{key}"),
            );
        }
        assert!(
            got["settings"]
                .get("specific_alert_sounds_enabled")
                .is_none(),
            "{name}"
        );
        assert_json_eq(&got["locations"], &want["locations"], name);
        assert_json_eq(&got["current_location"], &want["current_location"], name);
    }
}
