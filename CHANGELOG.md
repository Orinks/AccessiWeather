# AccessiWeather Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added
- Press Alt+V then B on desktop to start a continuous Local Broadcast with saved audio settings. Close the controls with Escape to keep listening. Reopen with Alt+V then B to pause or resume with Alt+U or stop with Alt+S. US storm-cell tracking is separate from regional precipitation and movement. All Locations announces the rotation before the first city. Changing the selection stops the previous station. Music starts at 35% unless a level was saved. Press Alt+T for the transcript. Hear changed conditions, alerts, radar and forecast periods as updates arrive. Unchanged reports no longer loop. Play a selected passage on demand. Choose among four instrumental tracks with Alt+B, enable or mute music with Alt+E, and adjust voice and music separately. New urgent warnings interrupt playback.
- Choose View > Local Radar to explore nearby US storms, motion and possible hail or rotation with the keyboard. In the contiguous US, explore rain and snow near named communities, check estimated rainfall rates and possible movement and timing. Radar descriptions keep full community names such as Traverse City.
- Local Radar and Local Broadcast now describe radar the same way and compare each NOAA scan with earlier ones automatically.
- Radar now gives the rain rate at your location, flags areas where NOAA rates radar quality low, and falls back to NOAA's open data mirror.
- Within range of a US NEXRAD radar, Local Radar and Local Broadcast now say whether precipitation near you moves toward or away from that radar, and how fast.
- Closing Local Radar or stopping Local Broadcast now cancels a radar download mid-file instead of letting it finish.
- In Canada, Local Radar and Local Broadcast describe nearby mapped rain and snow within about 20 km, including direction, distance and gaps in coverage. When only a local reading is available, you’ll hear its limits.
- Local Radar and Local Broadcast now cover most of Europe with EUMETNET OPERA radar, with distance, direction, nearby towns, estimated rate and movement when three quarter-hour scans agree. Arrival estimates are measured from the scan time and may already have passed when you hear them. Both views skip older downloads outside radar coverage, use the same 30-minute expiry for OPERA scans and flag possible radar echoes when precipitation at ground level is uncertain.
- On iOS, you can now enable Critical Alerts in Settings, Alerts so Extreme and Severe warnings bypass Mute and Focus.
- In Settings, Alerts, you can now enable rapid air pressure change notifications with your preferred direction, threshold, and time window.
- In Settings, Data Sources, you can now choose Google Pollen or Atmospore with your own API key for US pollen forecasts.
- You can now opt in to notifications for SPC Mesoscale Discussions, WPC Precipitation Discussions, and SPC/WPC outlook upgrades on desktop and iOS.
- On iOS, Forecaster Notes now checks coordinate-based SPC convective and WPC excessive rainfall risk outlooks, watches, and mesoscale discussions for your exact location.
- Forecaster Notes and National Products on desktop and iOS now include all local NWS office discussions and national center discussions from WPC, CPC, SPC, NHC, and OPC.
- On iOS, Default, Classic Default, and Nature Sounds packs are now bundled and used by default for alert, event, and lifecycle notifications.
- In Settings, Audio, choose how scheduled readings speak and preview the system voice, rate, and pitch before saving.
- Pick a sound card in Settings, Audio, and notification sounds, NOAA Weather Radio, and SAPI5 scheduled readings all play through it.
- Show unavailable stations in the NOAA Weather Radio finder now lists every weather.gov transmitter, so you can see which covers you, even with no stream.
- Local Readings can now list the nearest backyard (CWOP) and mesonet stations from NOAA MADIS; turn it on in Settings, Display.
- NOAA Weather Radio has an Open on Broadcastify button that opens the feed page for 123 transmitters, including ones the app can't play, like Winston-Salem.
- On desktop, choose Tools > Weather Soundscape to hear current conditions through headphones. Listen to one saved location at a time, or rotate through them, and adjust each sound independently.

### Fixed
- Local Broadcast now gives local time instead of UTC for places you add by name outside the US. For places already saved, search again in Edit Location.
- Current conditions now keep valid NWS readings when Pirate Weather fails and check nearby stations if the first lacks a temperature.
- Local Radar now removes expired Doppler readings without a manual refresh and keeps newer observations. Local Broadcast identifies when only Doppler data is available.
- The NOAA Weather Radio dialog now opens big enough to show Show unavailable stations and every button without resizing.
- On iOS, VoiceOver no longer lands on dimmed Switch Location, Refresh, Edit, or Clear toolbar buttons when inactive, and now reads UV safety tips and aviation METAR/TAF messages.
- On iOS, previewing a sound pack in Settings now plays the same alert sample sound as the desktop app.
- On iOS, tapping a Forecast Discussion, Hazardous Weather Outlook, or Special Weather Statement notification now opens Forecaster Notes immediately without flashing or focusing the main Weather screen first.
- On iOS, tapping a Forecast Discussion or weather alert notification no longer crashes and opens the discussion directly.
- On iOS, custom sound-pack notification clips now play reliably when the phone is locked or right after updating.
- Desktop notifications identify changed NWS alerts, including marine alerts, as updates and stay quiet on unchanged reissues for locations already notified.
- Desktop forecast discussion notifications no longer wait for a full weather refresh.
- Switching locations on desktop no longer repeats forecast discussion notifications from cached forecasts.
- On iOS, weather alert notifications now sync right away when you change settings or locations and keep alerting while moving within the same zone.
- Show unavailable stations still lists NOAA Weather Radio transmitters when the online stream directory can't load.
- VoiceOver now reads the empty-search error when you click Search in Add Location.
- The Weather Assistant delays its welcome so NVDA’s initial dialog focus does not interrupt it.
- VoiceOver announcements no longer wait for automation replies on the app's main thread.
- On iOS, the Alerts tab distinguishes a successful check with no active alerts from unavailable or unsupported alerts.
- On macOS, errors and other spoken messages now come through VoiceOver when it's running, and the system voice reads them when it isn't.
- Add Location opens faster on Windows, focuses search results, and announces validation errors. Enter searches from the search field and saves from the results list.
- Pressing Enter in Edit Location's address search now searches instead of saving and closing the dialog on Linux.
- On Linux, pressing the Search button with the keyboard in Add Location now moves focus to the results instead of losing it.
- Updating on macOS now actually installs the new version instead of reopening the old one and offering the same update again.
- Add Location search results now show on macOS, so VoiceOver users can pick a result and save the location.
- On iOS, the daily forecast includes all available day and night periods for the number of days you choose in Settings.

## [0.11.0] - 2026-10-28

### Added
- You can now get alert notifications for all saved locations, not just the selected one, and each names its location. Turn it on in Settings, Alerts tab.
- You can now have the weather read aloud on a schedule, such as every half hour, from Tools > Scheduled Readings.
- Add Location now has a Country to search in filter, starting on your computer's region, and results show each place's region and country.
- You can now add a location by typing its coordinates, such as 1.35, 103.82, into Add Location.
- View > Local Readings shows official readings from the nearest stations worldwide, plus Singapore NEA rain, haze and forecasts and German DWD observations.
- First-run setup now asks which units you want, and new installs show units that match each location instead of Fahrenheit first.
- Air quality now uses the European AQI for European locations, with a Settings choice to always use US or European AQI.
- The Air Quality window lists each pollutant's level and index category, and says whether each reading is observed or modelled, with its source.
- Add a free OpenAQ API key in Settings to see measured readings from the nearest air monitor, with AirNow or the forecast model as a fallback.
- You can now get a notification when air quality reaches a level you choose; turn it on in Settings, Alerts tab.

### Changed
- AccessiWeather is now rebuilt in Rust as a native app for Windows, macOS and Linux, and updating keeps your saved locations and settings.
- The OpenRouter model picker drops the retired Llama 3.3 70B option; choose the free router, the paid auto router, or browse models.

### Fixed
- Searching a 5-digit postcode outside the US, such as 50000 for Kuala Lumpur, no longer gets turned into a US ZIP code.
- Sounds now follow your default output device when you switch between headphones and speakers, instead of staying on the old one.
- AccessiWeather no longer opens a terminal window alongside the app on Windows.
- Portable updates on Windows no longer open a command window while they install.
- NOAA Weather Radio now loads its station list and stream links from the WeatherIndex directory, so new and retired stations stay current instead of relying on a stale built-in list.
- The radio finder now shows transmitter status: degraded stations say so, and out-of-service ones appear only with Show unavailable stations on.
- AI error messages now distinguish invalid keys, depleted credits, denied access, unavailable models, rate limits, connection or timeout failures, and model refusals across the Weather Assistant and explanation views, without displaying raw provider errors.
- After an AI summary finishes, keyboard focus moves to the result when Explain was focused; failed Weather Assistant questions return to the input for editing, and key errors point to the correct AI settings tab.
- AI explanations now use your updated custom prompt and instructions immediately, and the Weather Assistant checks alerts for the selected place even when a model supplies an ambiguous location. It also reports when an alert shown in the app is missing from the live point lookup.
- OpenRouter key validation now checks the key without generating a response, so unavailable models and account limits no longer make a valid key appear invalid. It reports exhausted key spending allowance, connection and service problems separately, without freezing Settings.
- Venice key validation distinguishes rejected keys from permission problems and reports when all listed balances are depleted.
- Settings reports a secure-storage failure instead of claiming an API key was saved, and keeps the prior key in memory if the new write fails.
- If a key changes during validation, Settings asks to validate the new value instead of reporting the earlier key's result.
- Closing Settings with Escape or Cancel now asks whether to save your changes, so a provider switch isn't silently thrown away.
- AI explanations usually arrive in a few seconds: models skip hidden reasoning, and a busy or stalled model is dropped instead of hanging for minutes.
- The weather assistant gives up on a stalled model after 30 seconds, and OpenRouter's free router no longer chains through extra backup models.
- OpenRouter explanations stop on authentication, permission and credit errors, avoid logging response text, and limit free-model fallback attempts so a failing model does not leave the app waiting through a long chain of retries.

## [0.10.2] - 2026-09-22

### Fixed
- Explain Weather and the Weather Assistant work again with OpenRouter and Venice after the update that broke every AI model.

## [0.10.1] - 2026-09-20

### Changed
- The show, hide and read-tray hotkeys now default to Ctrl+Alt+Shift+W, M and I, so they no longer steal Ctrl+Shift shortcuts from your browser or screen reader.
- Edit Location is now F2, and NOAA Weather Radio opens with Ctrl+N.
- AccessiWeather tells you when another program already owns a window or tray hotkey, instead of failing silently. Windows only.
- A shortcut Settings won't accept now gets focus along with the message, so you can fix it right away.

## [0.10.0] - 2026-09-14

### Added
- Browse and pick Venice text models in AI settings, with token prices, cost and function-calling filters, and your credit balance when your key allows.
- A Get Venice API key button in AI settings opens Venice's signup and API settings page.
- Choose Venice AI for weather explanations and the Weather Assistant with your own key and prepaid credits; OpenRouter stays the default.
- Choose wind speed units (mph, km/h or m/s) separately from temperature units in Settings; Explain Weather follows the choice.
- Reorder saved locations from the Location menu; the order survives restarts.
- Set shortcuts in Advanced Settings to restore the window, hide it to the tray, and read tray information, which work while hidden on Windows.
- Ctrl+Shift+L now opens Edit Location.
- Start and stop NOAA Weather Radio from anywhere with Ctrl+Alt+Shift+R, even with AccessiWeather in the tray (Windows only).
- Rebind the radio hotkey on the General tab in Settings, or clear the field to turn it off.
- AccessiWeather now keeps a log file in a logs folder next to your settings, so there's something to send when reporting a problem.
- A portable copy keeps its logs inside the portable folder.
- Automatic updates now work on Linux from the AppImage, the same way they do on Windows.
- Running from the tarball, AccessiWeather downloads and verifies the update and tells you where the file is and how to finish installing it.
- Linux releases now include an AppImage that runs on Fedora, Ubuntu, Arch, openSUSE and other distros; mark it executable and run it.
- US locations can use official EPA AirNow observations for current air quality when you add your AirNow API key in Settings.
- A Validate AirNow key button on the Data Sources tab tests your key and tells you whether it works.

### Changed
- The Venice model browser's Provider filter lists the model vendors, such as Anthropic, OpenAI and Google, instead of a single Venice entry.
- The AI settings tab shows only the key and model fields for the provider you've selected.

### Fixed
- Weather Assistant requests live weather more reliably with Venice and OpenRouter, keeps lookup results for follow-up questions, and gets complete measurements with observation times.
- NWS lookups now follow coordinate-precision redirects instead of falling back to another weather source.
- Weather Assistant can find international locations instead of only U.S. places with similar names.
- Creating a fresh settings file keeps API keys already saved on your computer available in Settings.
- NWS feels-like temperatures use calculated wind chill or heat index when observations leave them out.
- Explain Weather follows your selected units, including automatic location-based units.
- NOAA Weather Radio auto-tune no longer starts for alerts a real weather radio would sleep through; it goes by the alert's SAME code now.
- AirNow observations now reach the display, so the AQI, pollutant and observation time match AirNow.gov.
- AirNow air quality now works for US locations saved before country detection existed.
- Weather Assistant queries that need live weather let OpenRouter's free endpoint pick an available model instead of failing when a hardcoded one is retired.

## [0.9.0] - 2026-07-21

### Changed
- New default sounds: The alert and notification audio has been completely replaced with a warm, gentle set of wooden-mallet tones. The old pack was full of piercing high-frequency tones - some dumping most of their energy into the harsh 3-6 kHz range - and one alert ran a jarring 12 seconds. The new sounds stay in a soft, low register (around 200-500 Hz), are short, and are grouped by severity so an advisory, a watch, a warning, and an extreme alert each sound distinct without ever being shrill. Prefer the old set? It's still available as "Classic Default", a downloadable optional pack in the sound manager, with the worst ear-piercing tones softened.
- Forecaster Notes can now show official NWS Surf Zone Forecasts for regional beaches where available, with surf/beach condition alternatives from supported global sources when an official SRF product is not available.
- AccessiWeather can now automatically tune NOAA Weather Radio for qualifying alerts that use Specific Area Message Encoding (SAME) when you turn on the opt-in setting on the Alerts tab, then stop after the duration you choose when a reliable station match is available.
- NOAA Weather Radio now opens independently of saved weather locations and keeps playing after you close the player until you press Stop or exit the app.
- The NOAA Weather Radio Station Finder now has clearer modes for searching all stations, browsing by full state or territory name, and finding nearby stations by coordinates.
- NOAA Weather Radio stations can now be saved as favorites, with a Favorites finder mode and optional nearby-station lookup from your saved AccessiWeather locations.

### Fixed
- Air quality, pollen, and UV readings now show the current hour instead of a forecast hour. AccessiWeather was reading the far end of Open-Meteo's multi-day hourly forecast, so the AQI, dominant pollutant, "current" pollutant breakdown, and hourly trend could all reflect a time days away rather than right now.
- The Air Quality dialog's hourly forecast now shows real clock times (like "2:00 PM") instead of generic "Hour 1" through "Hour 12" labels.
- Screen reader announcements work again in installed builds — the Weather Assistant now auto-reads replies, and other spoken announcements are back. The installer was shipping without the speech library's native component, so announcements were silently skipped.
- The `{precip}` and `{precip_chance}` tray placeholders now show real values instead of N/A. Precipitation chance comes from the current hour's forecast (observations never include it), and Open-Meteo's current precipitation amount now reaches the tray.
- Canadian locations now show barometric pressure in kilopascals, such as 101.3 kPa, when using automatic units.
- Current conditions and tray text now omit feels-like or heat-index details when they are unavailable instead of announcing them as `N/A`.
- "Launch automatically at startup" now survives app updates. Windows startup registration moved from a Startup-folder shortcut to the standard registry Run entry, and AccessiWeather repairs it on every launch — so an update can't silently uncheck the setting or stop the app from starting with Windows.
- The startup checkbox no longer unchecks itself when Windows is slow: checking startup status is now instant instead of relying on a PowerShell probe that could time out right after a reboot or update.
- Disabling AccessiWeather in Task Manager's Startup apps is now respected — the Settings checkbox shows it as off, and re-checking it in Settings turns it back on properly instead of appearing enabled while never launching.
- Upgrading from an older version now migrates the old Startup-folder shortcut automatically, so you won't get double launches or a stale shortcut pointing at a removed install.
- Saving Settings after turning on automatic startup now returns to the main window faster while still updating the OS startup registration.
- NOAA Weather Radio SAME auto-tune now starts again when an existing qualifying alert materially escalates, while still ignoring routine updates and cancellations.
- NOAA Weather Radio auto-tune now starts only for the first issuance of a qualifying SAME alert, reliably stops after your configured playback duration, and no longer restarts for later updates or cancellations of the same alert.
- Feels-like and heat-index readings now ignore implausibly warm provider values when the current temperature and humidity do not support them, while keeping valid humid heat-index and cold wind-chill readings.
- Unknown or uncategorized weather alerts now have a mappable default sound, and missing custom-pack event sounds fall back to the matching default sound before generic notification audio.
- NOAA Weather Radio Station Finder now repopulates stations when leaving an empty Favorites view, so you no longer need to reopen the radio dialog.
- Feels-like temperatures now keep showing in tray text when only one temperature unit is available, instead of falling back to `N/A`.
- Editing a location now tells you when the new name is empty or already in use, instead of silently discarding your changes.
- The tray text format dialog now warns you about unknown placeholders or unbalanced braces before saving, so a typo like `{tmp}` can't quietly end up in your tray tooltip.
- Closing the Add or Edit Location dialog while a search or current-location detection is still running no longer risks a crash.
- Weather history's "Today vs Yesterday" section now reads naturally when both days have the same temperature, instead of "is 0.0°F about the same than yesterday".

## [0.8.1] - 2026-06-26

### Fixed
- Canadian locations now show barometric pressure in kilopascals, such as 101.3 kPa, when using automatic units.

## [0.8.0] - 2026-06-19

### Changed
- Forecaster Notes can now show official NWS Surf Zone Forecasts for regional beaches where available, with surf/beach condition alternatives from supported global sources when an official SRF product is not available.
- AccessiWeather can now automatically tune NOAA Weather Radio for qualifying alerts that use Specific Area Message Encoding (SAME) when you turn on the opt-in setting on the Alerts tab, then stop after the duration you choose when a reliable station match is available.
- NOAA Weather Radio now opens independently of saved weather locations and keeps playing after you close the player until you press Stop or exit the app.
- The NOAA Weather Radio Station Finder now has clearer modes for searching all stations, browsing by full state or territory name, and finding nearby stations by coordinates.
- NOAA Weather Radio stations can now be saved as favorites, with a Favorites finder mode and optional nearby-station lookup from your saved AccessiWeather locations.

### Fixed
- Current conditions and tray text now omit feels-like or heat-index details when they are unavailable instead of announcing them as `N/A`.
- The Settings startup checkbox now reflects and repairs the actual OS startup registration instead of trusting a stale saved preference.
- Saving Settings after turning on automatic startup now returns to the main window faster while still updating the OS startup registration.
- NOAA Weather Radio SAME auto-tune now starts again when an existing qualifying alert materially escalates, while still ignoring routine updates and cancellations.
- NOAA Weather Radio auto-tune now starts only for the first issuance of a qualifying SAME alert, reliably stops after your configured playback duration, and no longer restarts for later updates or cancellations of the same alert.
- Feels-like and heat-index readings now ignore implausibly warm provider values when the current temperature and humidity do not support them, while keeping valid humid heat-index and cold wind-chill readings.
- Unknown or uncategorized weather alerts now have a mappable default sound, and missing custom-pack event sounds fall back to the matching default sound before generic notification audio.
- NOAA Weather Radio Station Finder now repopulates stations when leaving an empty Favorites view, so you no longer need to reopen the radio dialog.
- Feels-like temperatures now keep showing in tray text when only one temperature unit is available, instead of falling back to `N/A`.
- Editing a location now tells you when the new name is empty or already in use, instead of silently discarding your changes.
- The tray text format dialog now warns you about unknown placeholders or unbalanced braces before saving, so a typo like `{tmp}` can't quietly end up in your tray tooltip.
- Closing the Add or Edit Location dialog while a search or current-location detection is still running no longer risks a crash.
- Weather history's "Today vs Yesterday" section now reads naturally when both days have the same temperature, instead of "is 0.0°F about the same than yesterday".

## [0.7.2] - 2026-05-30

### Added
- You can now choose "Use my current location" when adding or updating a saved location. AccessiWeather asks the OS once, only after you press the button, and keeps manual search available if location access is denied or unavailable.
- Alert updates can now use their own mappable sound in sound packs.
- Settings > Audio can now enable specific-alert sounds per sound pack, so packs with sounds like `tornado_watch` and `tornado_warning` keep working while severity-only packs stay simple.
- First-run setup can now import existing settings and encrypted API keys from the wizard, or exit with Escape at any wizard step when you want to configure everything yourself.
- You can now search for a US street address when adding or editing a location, so AccessiWeather can save coordinates for that specific address instead of the nearest city or ZIP result.
- Saved locations now stay sorted alphabetically in the location list (#667).
- You can now choose to sort saved locations alphabetically or nearest to the current location.
- **Daily Climate Reports in Forecaster Notes** — You can now read the latest NWS Daily Climate Report for supported US climate stations, with station-aware lookup, cached refreshes, history through Advanced Lookup, and optional update notifications.
- **National Products in Forecaster Notes** — Forecaster Notes now opens a dedicated National Products dialog for SPC, WPC, NHC, CPC, and other national NWS text products. The new view replaces the old Nationwide Discussions scraper with IEM AFOS plain-text products while keeping the existing Advanced Lookup path available for direct product searches (#641).
- **Guided Advanced Lookup in Forecaster Notes** — Advanced Lookup now organizes NWS and IEM text products into product groups with clearer product choices, office selection, date presets, result limits, sort order, source selection, aviation AFD, center, WMO, and text-match filters.

### Changed
- Linux downloads now ship as `.tar.gz` tarballs instead of ZIP files.
- Alert sounds and sound-pack creation now focus on alert severity instead of a long list of specific alert names, while existing packs can keep their older mappings.

### Fixed
- Edit Location and Settings > AI prompt fields now expose their visible labels correctly to screen readers.
- Reliability fixes now prevent several update, notification, tray tooltip, dialog, NOAA radio, and alert-refresh edge cases from interrupting normal use.
- Detected current locations outside the US now get an editable place name when reverse geocoding can identify the coordinates.
- Editing a location after using "Use my current location" now refreshes the editable name and saved US metadata for the detected point, so locations don't quietly fall back to metric defaults.
- Notification sounds now recover after Windows sleep or hibernation, so update
  notifications don't fall back to only the generic Windows toast sound.
- Plain Language Summary now shows and speaks which OpenRouter model it is trying, when it falls back from a busy free model, and why the final model was used.
- Forecaster Notes AI summaries now use the same default prompt for every text product unless you've set custom AI prompt options.
- Default AI summaries now stay grounded in the provided weather text or data, so they are less likely to invent forecast details when summarizing reports.
- Relaunching AccessiWeather on Windows now reliably restores the already-running window from desktop shortcuts, direct EXE launches, and portable copies without relying on the window title.
- Restoring the running AccessiWeather window on relaunch, and bringing it to the front from a notification, now work reliably on 64-bit Windows instead of leaving the window in the background.
- Relaunching AccessiWeather no longer briefly activates the already-running window twice in rare fallback cases.
- Alt+F4 now stays routed through the normal close-to-tray behavior after switching between All Locations and saved locations.
- Automatic Windows startup now stays in the background when AccessiWeather is already running, and startup shortcuts are recreated with a stable AccessiWeather target for portable copies.
- The Windows installer now closes running AccessiWeather copies automatically before installing, then can launch the updated app normally when setup exits.
- Alt+F4 now respects "Minimize to the notification area when closing" again, so keyboard users can send AccessiWeather to the background without exiting.
- Launching AccessiWeather no longer focuses a browser tab whose title starts with "AccessiWeather" instead of opening the app.
- Open-Meteo location searches now handle common city/state or city/country entries like "New York, NY" and "London, UK" when adding locations.
- The Windows installer now waits for any running AccessiWeather copy before replacing files, including portable copies launched from a folder.
- Plain Language Summary now works for Daily Climate Reports and other Forecaster Notes text products, not just AFD, HWO, and SPS.
- Weather Assistant now avoids a removed OpenRouter free model, so automatic free mode no longer fails with a 404 before answering.
- Opening AccessiWeather no longer sends catch-up notifications for older Forecaster Notes updates; text-product notifications now start from the current session, and HWO/SPS checks run after their latest products are loaded.
- Default soundpack now includes specific sounds for mapped weather alert types.
- Pirate Weather minute-by-minute precipitation notifications now wait until start/stop changes are near-term and no longer count down repeatedly for the same rain event.
- Saving Settings no longer waits on the Windows startup shortcut check unless you actually change the launch-at-startup checkbox.
- Settings now opens without waiting on the Windows startup shortcut check.
- The weather-refresh completion sound is now off by default, and switching to a cached location no longer plays it before the real refresh finishes.
- Open-Meteo forecasts now keep unit-aware wind, visibility, snow depth, pressure, and freezing-level details instead of misreading feet, meters, or kilometers in some payloads.
- Open-Meteo daily forecasts now include low temperatures and wind details when the API provides them.
- Weather history comparisons now skip incomplete Open-Meteo archive responses instead of comparing against placeholder zero values.
- Pressure outlooks no longer show unrealistic swings when current conditions and hourly forecasts use mixed pressure reference levels.
- NWS and Pirate Weather data handling is more accurate: NWS alert lookups now avoid rejected radius parameters and stale cross-location alert caches, while Pirate Weather no longer treats precipitation rate as accumulated amount or reuses US units for international minutely precipitation checks.
- NWS forecasts now pair daytime highs with following nighttime lows when NWS provides day/night forecast periods.
- Smart Auto mode now keeps the NWS forecaster discussion from its main NWS fetch, avoids a duplicate follow-up request when it already has that discussion, and chooses Open-Meteo for extended US forecasts even if Pirate Weather is listed first.
- Smart Auto mode now fills in current condition text from Open-Meteo or Pirate Weather when NWS reports an empty or unknown condition.
- Canadian locations near the border no longer try NWS in Automatic mode when an older/manual location is missing a saved country code.
- IEM text-product lookup errors no longer appear as if they were valid forecaster text.
- Alerts now honor your selected alert area during regular refreshes, including state and zone alert modes.
- Zone alert mode now checks both county and forecast zones so county-based watches and warnings are less likely to be missed.
- The "Launch automatically at startup" setting now updates the system startup entry instead of only saving the checkbox.
- Repeated checks of unchanged alerts no longer use up notification rate-limit capacity before newer alerts are handled.
- The update dialog now shows release notes as screen-reader-friendly plain text instead of raw Markdown.
- Linux packages now include the files needed for notification sounds.
- Linux packages now avoid a startup compatibility issue on some systems.
- Forecaster Notes now starts with NWS discussion tabs only and adds IEM-backed tabs only when active SPC/WPC products apply to your selected location.
- Pirate Weather now requests API v2 data and carries v2 precipitation types like freezing rain and wintry mix into current, daily, and hourly forecasts.
- Forecaster Notes now hides Hazardous Weather Outlook and Special Weather Statement tabs when NWS confirms there is no matching product for the selected office.

## [0.6.0] - 2026-04-24

### Added
- You can now grab the whole alert — headline, details, instructions, timestamps — in one click with the new **Copy to clipboard** button in the alert dialog. Works the same whether you use separate fields or the combined view.
- **Edit Location** — a new "Edit Location" button and menu item in the Location menu let you toggle Marine Mode on existing locations without having to remove and re-add them
- **NOAA radio station count chooser** — the NOAA Weather Radio dialog now lets you pick how many nearby stations to load (10, 25, 50, 100, or All) without digging through the main Settings window
- **Precipitation timeline dialog** — View > Precipitation Timeline now opens a dedicated Pirate Weather minutely precipitation timeline with a quick summary and minute-by-minute plain-text breakdown
- **Faster Pirate Weather rain checks are opt-in** — a new notification setting lets you check minutely precipitation more often when rain is likely, while the default cadence stays closer to Pirate Weather's recommended update window
- **Single combined alert view** — pick "Single combined view" in Settings > Display > Alert display to read the whole alert (headline, description, instruction, Issued, and Expires) in one scrollable edit box with a Close button. The original separate-fields layout is still the default
- **Configurable date format** — choose how dates are shown: ISO (2026-04-18), US short (04/18/2026), US long (April 18, 2026), or EU (18/04/2026). Applies to timestamps in the new combined alert view for now
- **Pressure outlook for fishing and planning** — pressure trends now say when a barometric pressure drop or rise is predicted, and Settings > Display lets you choose the pressure outlook range from 1 hour to 7 days

### Fixed
- **Pirate Weather minutely precipitation units** — rain-start notifications now evaluate Pirate Weather minutely intensity in consistent mm/hr units, and the timeline shows the unit plus uncertainty when Pirate Weather provides it
- **NOAA radio station count now sticks** — your nearby-station limit is saved with NOAA radio preferences and reused the next time you open the dialog, while preferred stream choices keep working as before
- **Automatic update checks now fire on long-running sessions** — the 24-hour update check used a single long wxTimer that could silently skip its tick after the computer slept or hibernated, so users who left the app open had to check manually. The scheduler now polls every 15 minutes and uses wall-clock elapsed time, so checks run on schedule even across sleep/wake cycles
- **Adaptive Pirate Weather minutely polling** — minutely precipitation checks now stay near Pirate Weather's recommended cadence by default, with an opt-in faster check cadence when the hourly forecast suggests rain is likely soon (#565)

## [0.4.5] - 2026-03-26

### Added
- **Optional in-app alert detail popups** — while AccessiWeather is already running, you can now choose to open newly eligible alert details immediately instead of only getting toast notifications (#578)
- **Pirate Weather full integration** — Pirate Weather is now a first-class data source with alerts, hourly and minutely forecasts, and automatic fusion alongside NWS and Open-Meteo (#479)
- **AVWX aviation source** — TAF and METAR data from AVWX for international locations (#480)
- **All Locations summary view** — see a compact weather overview for all your saved locations at once (#518)
- **ScreenReaderAnnouncer** — new dynamic announcement system for status changes, ensuring NVDA and other screen readers get timely updates without polluting the status bar (#525)
- **Configurable auto mode source list** — choose which sources are eligible when using Smart Auto mode (#531)
- **All Locations tray placeholder** — `{alert}` tray text placeholder shows the most severe active alert across all locations (#519)
- **Whole-numbers display setting** — global option to round all displayed values to whole numbers (#476)
- **Auto unit preference** — units default to metric or imperial based on the detected country of the selected location (#490)
- **Improved geocoding** — international locations with special characters (accents, non-ASCII) now resolve correctly (#491)
- **Humidity and dewpoint in hourly forecasts** (#499)
- **Pirate Weather hourly/minutely summaries** surfaced in auto mode (#498)
- **AFD section extraction** — Area Forecast Discussion change notifications now summarize the relevant changed sections (#453)
- **Version shown in About dialog** (#451)
- **Alert timing controls moved to Advanced dialog** — declutters the main Settings window (#524)
- **Separate daily and hourly forecast sections** — navigable independently with screen readers (#501)

### Changed
- **Open-Meteo now handles extended forecasts** — replaces the previous NWS+OM stitching approach for cleaner multi-day data (#484)
- **Default soundpack converted from WAV to OGG** — smaller file size, same quality (#542)
- **Status bar replaces custom status label** — NVDA End-key navigation now works correctly in the main window (#539)
- **Redundant US/international priority combo boxes removed** from Settings (#535)
- **Minimum Python version bumped to 3.11**
- **Parallel fetch timeout is now configurable**
- Runtime alert and notification state migrated to normalized storage roots (#468)

### Fixed
- **Action Center notification clicks now reopen AccessiWeather** — clicking a weather alert or discussion update restores the running app and opens the matching dialog instead of doing nothing (#573)
- **Forecast timezone labels now honor the location timezone consistently** — daily generated times and hourly forecast labels use named zones like BST when available instead of falling back to UTC/GMT offsets (#572)
- **Permanent refresh freeze** — weather updates no longer stop indefinitely when a location is added or removed while a background fetch is in progress (#545)
- **stop_all_sounds() now works** — was silently doing nothing; now properly stops all active audio streams (#545)
- **Announcer cleanup on exit** — ScreenReaderAnnouncer is now shut down properly when the window closes (#545)
- **Auto-source checkboxes update immediately** when a VC/PW API key is entered or cleared in Settings (#545)
- **Routine status bar calls removed** — NVDA no longer announces every background weather refresh as a status change (#543)
- **NWS detailed forecast text restored** — was accidentally hidden by a removed setting (#537)
- **Data source is now strictly respected** — selecting a specific source no longer silently falls back to NWS (#530)
- **Fields hidden when not provided by source** — no more blank or stale values from a previous source showing through (#528)
- **Visibility capped at 10 statute miles** in Open-Meteo output (#532)
- **UV index uses real-time value** in Open-Meteo current conditions, not the daily maximum (#533)
- **API key portable bundle** now applies to the weather client on startup and refreshes when settings change (#523)
- **severe_weather_override defaults to False** — was accidentally opt-in on fresh installs
- **Pirate Weather source preference preserved** across restarts (#512)
- **Pirate Weather alert cancellation stabilized** — no more false cancellation announcements when an alert briefly disappears upstream (#503)
- **Pirate Weather WMO alerts treated as regional** — correctly labeled, not matched to county/zone (#504)
- **Duplicate NWS discussion notifications prevented** (#notifications)
- **Pirate Weather keyring resolution retried on startup** — fixes missing PW data after first launch (#515)
- **Tray wind direction** now displays as cardinal (N/NE/etc.) instead of raw degrees (#511)
- **Tray text format configuration improved** (#460)
- **AFD update notifications** now use cleaner, more informative text (#462)
- **Visual Crossing timeline API path corrected** (#465)
- **Canadian border city detection fixed** — cities near the US/Canada border now resolve to the correct country
- **Open-Meteo overnight lows** now display correctly (#497)
- **Auto-select newly added location** (#516)
- **UTC fallback crash, weather code messages, and expired alert display** fixed in combined bug hunt pass (#522)
- **Accessibility audit fixes** — button order, accessible labels, and keyboard focus corrected throughout (#520)

---

## [0.4.2] - 2025-12-16

### Added
- AI weather explanations and model browser - get AI-generated insights about your weather, and pick specific OpenRouter models instead of just "Auto (Free)" or "Auto (Paid)". Hit "Browse Models..." in the AI tab to search through all available models, filter by free/paid, and see context lengths and pricing
- HTML-based weather display with optional semantic HTML rendering for better accessibility
- Smart Auto Source with seasonal weather display - automatically picks the best weather source (NWS for US, Open-Meteo internationally) and shows you which source each piece of data came from
- Air Quality Dialog - dedicated view for detailed air quality and pollutant information accessible from the View menu
- Hourly air quality forecasts - see pollutant levels and AQI predictions for the coming hours
- Dynamic taskbar icon text - shows current weather conditions (temperature and conditions) in the taskbar on Windows 11+
- Weather history trends and pollen display - compare weather against yesterday and last week, with detailed pollen count forecasts
- Precipitation probability, snowfall, and UV index in forecasts - see detailed precipitation chance, expected snowfall amounts, and UV intensity in your forecast

### Changed
- Forecast display now uses WebView with optional semantic HTML rendering for faster performance

### Fixed
- API keys now persist in secure storage regardless of selected data source, fixing auto mode's ability to use Visual Crossing when configured
- System tray tooltip now shows actual weather data (like "45F Clear") instead of just "AccessiWeather" on Windows 11
- Hourly forecast times now display correctly in your location's timezone for all data sources (NWS and Visual Crossing were showing UTC times, causing incorrect displays like "0:00 AM" for midnight UTC)
- Forecast periods no longer appear twice - the app now picks the best single source (NWS for US, Open-Meteo internationally) instead of merging forecasts from multiple sources with different naming conventions
- Snow depth and snowfall values now display correctly - Open-Meteo was returning data in metric units (cm/meters) but the code treated them as imperial (inches/feet), causing values to be 2-3x too high

---

## [0.4.1] - 2025-11-20

### Highlights
- **Secure API Key Storage**: Integrated system keyring for safer storage of API credentials on Windows, macOS, and Linux—no more plain-text keys in config files.
- **Moon Phase Data**: Visual Crossing moon phase information now displays in the current conditions, showing lunar phase with readable descriptions.
- **Flexible Time Display**: Standardized time format controls across the app—choose between local time, UTC, or both, with 12/24-hour and timezone label toggles to suit your preferences.
- **Performance Improvements**: Implemented cache-first design with background enrichment updates, reducing unnecessary API calls by 80%+ and improving app responsiveness on slower connections.

### Added
- Secure API Key Storage via system keyring (Windows, macOS, Linux)
- Moon Phase Data integration from Visual Crossing (API integration complete; UI display pending)
- Flexible time display preferences (local/UTC toggle, 12/24-hour format, timezone labels)
- Fine-grained alert notification settings for alert type filtering
- Automatic weather refresh when app window returns to foreground

### Changed
- Time format preferences now consistently apply to all displayed timestamps (sunrise/sunset, forecasts, alerts, weather history)
- Cache-first architecture pre-warms forecasts in the background while serving cached data instantly to the user
- Alert notification settings UI for better accessibility and control
- Modernized sound pack manager and community browser interface
- Improved NWS observation station selection to prioritize quality data
- Enhanced international Open-Meteo support with better location search scoring

### Fixed
- Timezone display bug for sunrise/sunset times—now properly respects location timezone instead of shifting by local offset
- NWS temperature unit normalization inconsistencies
- Improved weather data coverage and aviation handling to reduce missing data gaps
- Sound pack manager async race conditions during import/delete
- NWS 'Last updated' timestamps now convert to location's timezone based on user display preferences
- Keyring now gracefully handles missing system integration without crashing
- Location search now returns correct results when adding locations

### Known Issues
- **Moon Phase Data (UI Not Displaying)**: Visual Crossing moon phase API calls are working correctly, but the UI is not yet displaying the retrieved moon phase information. The data is being fetched and cached successfully; this is a presentation-layer issue that will be resolved in a future patch.

### Upgrade Notes
- **API Keys**: Add your API keys through Settings > Data Sources. Keys are now stored securely in your system's keyring (Windows Credential Manager, macOS Keychain, Linux Secret Service) instead of plain text.
- Portable Windows builds should remove any legacy `config` folders next to the executable before extracting the new ZIP to ensure clean asset refresh.
- Need a fresh start? Use Settings > Advanced > Reset Application to clear your config and start fresh. Your config is stored in `%APPDATA%\.accessiweather` on Windows and `~/.accessiweather` on macOS/Linux.

---

## [0.4.0] - 2025-10-12 [YANKED]

⚠️ **Security Warning**: This release stored API keys in plain text in `accessiweather.json`. Upgrade to v0.4.1+ immediately.

### Added
- Desktop app rebuilt on BeeWare's Toga toolkit for native UI across Windows, macOS, Linux
- Weather History comparisons against yesterday and last week using Open-Meteo archive
- Auto mode with enriched forecasts (sunrise/sunset, NWS discussions, Visual Crossing alerts)
- Sound pack manager with modular interface, mapping previews, creation wizard, community integration
- Update center with stable/beta/dev channels and checksum-verified downloads
- Expanded current conditions view (sunrise/sunset, UV, air-quality, pollen metrics)
- Universal Remove shortcut (Ctrl/Cmd+D) for locations and sound packs
- Startup management for automatic launch on Windows, macOS, Linux
- Accessible Weather History dialog with forecast discussion reader layout

### Changed
- Refined settings dialog with accessible dropdowns for temperature units and data sources
- Refactored codebase into modular packages (app shell, presenters, weather client, updater)
- Streamlined CI/CD with make.py-driven builds, nightly smoketests, checksum validation

### Fixed
- Normalized Open-Meteo timestamps for international forecasts
- Restored legacy `current` weather accessor compatibility
- Prevented duplicate application launches
- Removed unstable text-to-speech override controls

### Removed
- wxPython-based UI and related dependencies
- Unstable text-to-speech override functionality

---

## [0.3.1] and earlier

See git history for detailed changes prior to v0.4.0.
