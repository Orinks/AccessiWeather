//! macOS AppKit / CoreGraphics / Carbon integration:
//! - Accessory vs Regular activation policy so minimizing to the menu bar
//!   hides the app from Cmd+Tab and the Dock, and restoring brings it cleanly
//!   to the foreground for VoiceOver.
//! - Physical Control key state so Ctrl+Tab works in dialogs even though wxOSX
//!   maps `ControlDown()` to Command.
//! - System-wide hotkeys via Carbon `RegisterEventHotKey` (works in background
//!   Accessory mode without requiring Accessibility permissions).

/// Keycode and modifier translation between AccessiWeather / wxWidgets codes
/// and macOS Carbon HIToolbox constants. Compiled on all targets so unit tests
/// run everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) mod keymap {
    use aw_core::shortcuts::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

    pub(crate) const WXK_F1: u32 = 340;
    pub(crate) const CMD_KEY: u32 = 1 << 8;
    pub(crate) const SHIFT_KEY: u32 = 1 << 9;
    pub(crate) const OPTION_KEY: u32 = 1 << 11;
    pub(crate) const CONTROL_KEY: u32 = 1 << 12;

    /// NSEventModifierFlags bits (AppKit `NSEvent.h`).
    pub(crate) const NS_MOD_SHIFT: u64 = 1 << 17;
    pub(crate) const NS_MOD_CONTROL: u64 = 1 << 18;
    pub(crate) const NS_MOD_OPTION: u64 = 1 << 19;
    pub(crate) const NS_MOD_COMMAND: u64 = 1 << 20;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum SettingsTabKey {
        Next,
        Prev,
        Index(usize),
    }

    /// Classify a macOS `NSEvent` key-down (`keyCode` + `modifierFlags`) into a
    /// Settings dialog tab-navigation command.
    pub(crate) fn classify_macos_tab_key(key_code: u16, modifiers: u64) -> Option<SettingsTabKey> {
        let shift = (modifiers & NS_MOD_SHIFT) != 0;
        let ctrl = (modifiers & NS_MOD_CONTROL) != 0;
        let opt = (modifiers & NS_MOD_OPTION) != 0;
        let cmd = (modifiers & NS_MOD_COMMAND) != 0;

        if ctrl && !cmd && !opt {
            return match key_code {
                0x30 => Some(if shift {
                    SettingsTabKey::Prev
                } else {
                    SettingsTabKey::Next
                }), // Tab
                0x79 if !shift => Some(SettingsTabKey::Next), // PageDown
                0x74 if !shift => Some(SettingsTabKey::Prev), // PageUp
                _ => None,
            };
        }
        if cmd && !ctrl && !opt {
            if !shift {
                return match key_code {
                    0x12 => Some(SettingsTabKey::Index(0)), // 1
                    0x13 => Some(SettingsTabKey::Index(1)), // 2
                    0x14 => Some(SettingsTabKey::Index(2)), // 3
                    0x15 => Some(SettingsTabKey::Index(3)), // 4
                    0x17 => Some(SettingsTabKey::Index(4)), // 5
                    0x16 => Some(SettingsTabKey::Index(5)), // 6
                    0x1A => Some(SettingsTabKey::Index(6)), // 7
                    0x1C => Some(SettingsTabKey::Index(7)), // 8
                    _ => None,
                };
            }
            return match key_code {
                0x21 => Some(SettingsTabKey::Prev), // [
                0x1E => Some(SettingsTabKey::Next), // ]
                _ => None,
            };
        }
        None
    }

    /// Translate AccessiWeather's `MOD_*` bitmask into Carbon `RegisterEventHotKey`
    /// modifier flags.
    ///
    /// Cross-platform defaults store the primary shortcut modifier as `MOD_CONTROL`
    /// (e.g. `Ctrl+Alt+Shift+W`), which corresponds to Command on macOS (matching
    /// wxWidgets `CmdDown()`). When a combo explicitly sets both `MOD_CONTROL` and
    /// `MOD_WIN` (Command), `MOD_CONTROL` maps to physical Control and `MOD_WIN`
    /// maps to Command.
    pub(crate) fn aw_to_carbon_modifiers(modifiers: u32) -> u32 {
        let mut out = 0u32;
        if modifiers & MOD_ALT != 0 {
            out |= OPTION_KEY;
        }
        if modifiers & MOD_SHIFT != 0 {
            out |= SHIFT_KEY;
        }
        if modifiers & MOD_WIN != 0 {
            out |= CMD_KEY;
            if modifiers & MOD_CONTROL != 0 {
                out |= CONTROL_KEY;
            }
        } else if modifiers & MOD_CONTROL != 0 {
            out |= CMD_KEY;
        }
        out
    }

    /// Translate a wxWidgets keycode (`'A'..='Z'`, `'0'..='9'`, `WXK_F1..=WXK_F20`,
    /// Tab, Space, Escape) to a macOS ANSI virtual keycode (`Events.h`).
    pub(crate) fn wx_to_macos_keycode(wx_key: u32) -> Option<u32> {
        let code = match wx_key {
            // Letters (kVK_ANSI_*)
            0x41 => 0x00, // A
            0x42 => 0x0B, // B
            0x43 => 0x08, // C
            0x44 => 0x02, // D
            0x45 => 0x0E, // E
            0x46 => 0x03, // F
            0x47 => 0x05, // G
            0x48 => 0x04, // H
            0x49 => 0x22, // I
            0x4A => 0x26, // J
            0x4B => 0x28, // K
            0x4C => 0x25, // L
            0x4D => 0x2E, // M
            0x4E => 0x2D, // N
            0x4F => 0x1F, // O
            0x50 => 0x23, // P
            0x51 => 0x0C, // Q
            0x52 => 0x0F, // R
            0x53 => 0x01, // S
            0x54 => 0x11, // T
            0x55 => 0x20, // U
            0x56 => 0x09, // V
            0x57 => 0x0D, // W
            0x58 => 0x07, // X
            0x59 => 0x10, // Y
            0x5A => 0x06, // Z
            // Digits
            0x30 => 0x1D, // 0
            0x31 => 0x12, // 1
            0x32 => 0x13, // 2
            0x33 => 0x14, // 3
            0x34 => 0x15, // 4
            0x35 => 0x17, // 5
            0x36 => 0x16, // 6
            0x37 => 0x1A, // 7
            0x38 => 0x1C, // 8
            0x39 => 0x19, // 9
            // Special keys
            9 => 0x30,  // Tab
            32 => 0x31, // Space
            27 => 0x35, // Escape
            // Function keys F1..F20 (WXK_F1 = 340)
            k if (WXK_F1..WXK_F1 + 20).contains(&k) => {
                const F_KEYS: [u32; 20] = [
                    0x7A, // F1
                    0x78, // F2
                    0x63, // F3
                    0x76, // F4
                    0x60, // F5
                    0x61, // F6
                    0x62, // F7
                    0x64, // F8
                    0x65, // F9
                    0x6D, // F10
                    0x67, // F11
                    0x6F, // F12
                    0x69, // F13
                    0x6B, // F14
                    0x71, // F15
                    0x6A, // F16
                    0x40, // F17
                    0x4F, // F18
                    0x50, // F19
                    0x5A, // F20
                ];
                F_KEYS[(k - WXK_F1) as usize]
            }
            _ => return None,
        };
        Some(code)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn maps_letters_digits_specials_and_function_keys() {
            assert_eq!(wx_to_macos_keycode('R' as u32), Some(0x0F));
            assert_eq!(wx_to_macos_keycode('W' as u32), Some(0x0D));
            assert_eq!(wx_to_macos_keycode('M' as u32), Some(0x2E));
            assert_eq!(wx_to_macos_keycode('I' as u32), Some(0x22));
            assert_eq!(wx_to_macos_keycode('0' as u32), Some(0x1D));
            assert_eq!(wx_to_macos_keycode('5' as u32), Some(0x17));
            assert_eq!(wx_to_macos_keycode(9), Some(0x30));
            assert_eq!(wx_to_macos_keycode(32), Some(0x31));
            assert_eq!(wx_to_macos_keycode(27), Some(0x35));
            assert_eq!(wx_to_macos_keycode(WXK_F1), Some(0x7A));
            assert_eq!(wx_to_macos_keycode(WXK_F1 + 11), Some(0x6F)); // F12
            assert_eq!(wx_to_macos_keycode(9999), None);
        }

        #[test]
        fn maps_aw_modifiers_to_carbon_flags() {
            assert_eq!(
                aw_to_carbon_modifiers(MOD_CONTROL | MOD_ALT | MOD_SHIFT),
                CMD_KEY | OPTION_KEY | SHIFT_KEY
            );
            assert_eq!(
                aw_to_carbon_modifiers(MOD_WIN | MOD_ALT | MOD_SHIFT),
                CMD_KEY | OPTION_KEY | SHIFT_KEY
            );
            assert_eq!(
                aw_to_carbon_modifiers(MOD_CONTROL | MOD_WIN | MOD_ALT),
                CONTROL_KEY | CMD_KEY | OPTION_KEY
            );
        }

        #[test]
        fn classifies_macos_settings_tab_keys() {
            assert_eq!(
                classify_macos_tab_key(0x30, NS_MOD_CONTROL),
                Some(SettingsTabKey::Next)
            );
            assert_eq!(
                classify_macos_tab_key(0x30, NS_MOD_CONTROL | NS_MOD_SHIFT),
                Some(SettingsTabKey::Prev)
            );
            assert_eq!(classify_macos_tab_key(0x30, NS_MOD_COMMAND), None);
            assert_eq!(
                classify_macos_tab_key(0x12, NS_MOD_COMMAND),
                Some(SettingsTabKey::Index(0))
            );
            assert_eq!(
                classify_macos_tab_key(0x1C, NS_MOD_COMMAND),
                Some(SettingsTabKey::Index(7))
            );
            assert_eq!(
                classify_macos_tab_key(0x21, NS_MOD_COMMAND | NS_MOD_SHIFT),
                Some(SettingsTabKey::Prev)
            );
            assert_eq!(
                classify_macos_tab_key(0x1E, NS_MOD_COMMAND | NS_MOD_SHIFT),
                Some(SettingsTabKey::Next)
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod platform {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;

    use super::keymap::{
        aw_to_carbon_modifiers, classify_macos_tab_key, wx_to_macos_keycode, SettingsTabKey,
    };

    // --- AppKit / Objective-C runtime ---

    const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
    const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;

    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    unsafe fn shared_application() -> *mut c_void {
        let cls = objc_getClass(c"NSApplication".as_ptr());
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        let sel = sel_registerName(c"sharedApplication".as_ptr());
        let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const c_void);
        send(cls, sel)
    }

    /// Switch the app to Accessory policy (hidden from Dock and Cmd+Tab), and
    /// optionally hide the application so macOS returns focus to the previous
    /// app instead of leaving VoiceOver on a windowless process.
    pub(crate) fn set_activation_policy_accessory(hide_app: bool) {
        unsafe {
            let app = shared_application();
            if app.is_null() {
                return;
            }
            let set_policy: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> bool =
                std::mem::transmute(objc_msgSend as *const c_void);
            let sel = sel_registerName(c"setActivationPolicy:".as_ptr());
            let _ = set_policy(app, sel, NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY);

            if hide_app {
                let hide: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                    std::mem::transmute(objc_msgSend as *const c_void);
                let sel_hide = sel_registerName(c"hide:".as_ptr());
                hide(app, sel_hide, std::ptr::null_mut());
            }
        }
    }

    /// Switch the app back to Regular policy and bring it to the foreground.
    pub(crate) fn set_activation_policy_regular_and_activate() {
        unsafe {
            let app = shared_application();
            if app.is_null() {
                return;
            }
            let set_policy: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> bool =
                std::mem::transmute(objc_msgSend as *const c_void);
            let sel = sel_registerName(c"setActivationPolicy:".as_ptr());
            let _ = set_policy(app, sel, NS_APPLICATION_ACTIVATION_POLICY_REGULAR);

            let unhide: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const c_void);
            let sel_unhide = sel_registerName(c"unhide:".as_ptr());
            unhide(app, sel_unhide, std::ptr::null_mut());

            let activate: unsafe extern "C" fn(*mut c_void, *mut c_void, bool) =
                std::mem::transmute(objc_msgSend as *const c_void);
            let sel_activate = sel_registerName(c"activateIgnoringOtherApps:".as_ptr());
            activate(app, sel_activate, true);
        }
    }

    /// Make the native `NSTabView` (`wxNotebook` handle) the key window's first
    /// responder so VoiceOver and keyboard focus land on the Settings tab bar.
    pub(crate) fn focus_notebook_tabs(ns_view: *mut c_void) -> bool {
        if ns_view.is_null() {
            return false;
        }
        unsafe {
            let get_window: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const c_void);
            let win = get_window(ns_view, sel_registerName(c"window".as_ptr()));
            if win.is_null() {
                return false;
            }
            let make_first: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool =
                std::mem::transmute(objc_msgSend as *const c_void);
            make_first(
                win,
                sel_registerName(c"makeFirstResponder:".as_ptr()),
                ns_view,
            )
        }
    }

    // --- Local NSEvent key-down monitor for Settings dialog ---

    const NS_EVENT_MASK_KEY_DOWN: u64 = 1 << 10;
    const BLOCK_IS_GLOBAL: i32 = 1 << 28;

    #[repr(C)]
    struct BlockDescriptor {
        reserved: usize,
        size: usize,
    }

    #[repr(C)]
    struct GlobalBlock {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: unsafe extern "C" fn(*const GlobalBlock, *mut c_void) -> *mut c_void,
        descriptor: *const BlockDescriptor,
    }

    // Safety: the block has no captured state and its pointers are static/immutable.
    unsafe impl Send for GlobalBlock {}
    unsafe impl Sync for GlobalBlock {}
    unsafe impl Sync for BlockDescriptor {}

    extern "C" {
        static _NSConcreteGlobalBlock: c_void;
    }

    static SETTINGS_BLOCK_DESC: BlockDescriptor = BlockDescriptor {
        reserved: 0,
        size: std::mem::size_of::<GlobalBlock>(),
    };

    type TabKeyCallback = Box<dyn Fn(SettingsTabKey)>;

    struct MonitorState {
        ns_window: usize,
        callback: TabKeyCallback,
    }

    thread_local! {
        static SETTINGS_KEY_STATE: RefCell<Option<MonitorState>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn settings_key_monitor_invoke(
        _block: *const GlobalBlock,
        event: *mut c_void,
    ) -> *mut c_void {
        if event.is_null() {
            return event;
        }
        let get_win: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const c_void);
        let ev_win = get_win(event, sel_registerName(c"window".as_ptr())) as usize;

        let get_code: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u16 =
            std::mem::transmute(objc_msgSend as *const c_void);
        let key_code = get_code(event, sel_registerName(c"keyCode".as_ptr()));

        let get_flags: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
            std::mem::transmute(objc_msgSend as *const c_void);
        let flags = get_flags(event, sel_registerName(c"modifierFlags".as_ptr())) as u64;

        let Some(action) = classify_macos_tab_key(key_code, flags) else {
            return event;
        };

        let handled = SETTINGS_KEY_STATE.with(|slot| {
            let borrow = slot.borrow();
            let Some(state) = borrow.as_ref() else {
                return false;
            };
            if state.ns_window != 0 && ev_win != state.ns_window {
                return false;
            }
            (state.callback)(action);
            true
        });

        if handled {
            std::ptr::null_mut()
        } else {
            event
        }
    }

    /// Scoped AppKit `NSEvent` local key-down monitor so `Ctrl+Tab`,
    /// `Ctrl+Shift+Tab`, and `Cmd+1..8` work even when focus is on an
    /// `NSPopUpButton` (`wxChoice`) that swallows `EVT_CHAR_HOOK`.
    pub(crate) struct SettingsKeyMonitor {
        monitor: *mut c_void,
    }

    impl SettingsKeyMonitor {
        pub(crate) fn install(
            notebook_ns_view: *mut c_void,
            callback: impl Fn(SettingsTabKey) + 'static,
        ) -> Option<Self> {
            unsafe {
                let ns_window = if notebook_ns_view.is_null() {
                    0
                } else {
                    let get_win: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                        std::mem::transmute(objc_msgSend as *const c_void);
                    get_win(notebook_ns_view, sel_registerName(c"window".as_ptr())) as usize
                };

                let cls = objc_getClass(c"NSEvent".as_ptr());
                if cls.is_null() {
                    return None;
                }

                // Build a static global block (no captured state, safe to pass
                // to addLocalMonitorForEventsMatchingMask:handler:).
                static BLOCK: OnceLock<GlobalBlock> = OnceLock::new();
                let block = BLOCK.get_or_init(|| GlobalBlock {
                    isa: std::ptr::addr_of!(_NSConcreteGlobalBlock),
                    flags: BLOCK_IS_GLOBAL,
                    reserved: 0,
                    invoke: settings_key_monitor_invoke,
                    descriptor: &SETTINGS_BLOCK_DESC,
                });

                SETTINGS_KEY_STATE.with(|slot| {
                    *slot.borrow_mut() = Some(MonitorState {
                        ns_window,
                        callback: Box::new(callback),
                    });
                });

                let add_monitor: unsafe extern "C" fn(
                    *mut c_void,
                    *mut c_void,
                    u64,
                    *const GlobalBlock,
                ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const c_void);
                let sel =
                    sel_registerName(c"addLocalMonitorForEventsMatchingMask:handler:".as_ptr());
                let monitor = add_monitor(cls, sel, NS_EVENT_MASK_KEY_DOWN, block);
                if monitor.is_null() {
                    SETTINGS_KEY_STATE.with(|slot| *slot.borrow_mut() = None);
                    return None;
                }
                Some(Self { monitor })
            }
        }
    }

    impl Drop for SettingsKeyMonitor {
        fn drop(&mut self) {
            SETTINGS_KEY_STATE.with(|slot| *slot.borrow_mut() = None);
            if !self.monitor.is_null() {
                unsafe {
                    let cls = objc_getClass(c"NSEvent".as_ptr());
                    if !cls.is_null() {
                        let remove: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                            std::mem::transmute(objc_msgSend as *const c_void);
                        remove(
                            cls,
                            sel_registerName(c"removeMonitor:".as_ptr()),
                            self.monitor,
                        );
                    }
                }
                self.monitor = std::ptr::null_mut();
            }
        }
    }

    // --- CoreGraphics physical Control key check ---

    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE: i32 = 0;
    const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }

    /// True when the physical Control key (`⌃`) is currently held down.
    pub(crate) fn is_physical_control_down() -> bool {
        let flags =
            unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE) };
        (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0
    }

    // --- Carbon system-wide hotkeys ---

    type EventTargetRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;

    type EventHandlerUPP = unsafe extern "C" fn(
        in_handler_call_ref: EventHandlerCallRef,
        in_event: EventRef,
        in_user_data: *mut c_void,
    ) -> i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
    const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"AWHT");
    const NO_ERR: i32 = 0;
    const EVENT_NOT_HANDLED_ERR: i32 = -9874;

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerUPP,
            in_num_types: usize,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> i32;
        fn GetEventParameter(
            in_event: EventRef,
            in_name: u32,
            in_desired_type: u32,
            out_actual_type: *mut u32,
            in_buffer_size: usize,
            out_actual_size: *mut usize,
            out_data: *mut c_void,
        ) -> i32;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> i32;
        fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> i32;
    }

    type HotkeyCallback = Box<dyn Fn(i32) + Send + Sync + 'static>;
    static HOTKEY_CALLBACK: OnceLock<HotkeyCallback> = OnceLock::new();

    unsafe extern "C" fn carbon_hotkey_handler(
        _call_ref: EventHandlerCallRef,
        event: EventRef,
        _user_data: *mut c_void,
    ) -> i32 {
        let mut hk_id = EventHotKeyID {
            signature: 0,
            id: 0,
        };
        let status = GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            std::ptr::null_mut(),
            (&mut hk_id as *mut EventHotKeyID).cast::<c_void>(),
        );
        if status != NO_ERR || hk_id.signature != HOTKEY_SIGNATURE {
            return EVENT_NOT_HANDLED_ERR;
        }
        if let Some(cb) = HOTKEY_CALLBACK.get() {
            cb(hk_id.id as i32);
        }
        NO_ERR
    }

    pub(crate) struct HotkeyManager {
        registered: BTreeMap<i32, EventHotKeyRef>,
    }

    impl HotkeyManager {
        pub(crate) fn install(on_hotkey: impl Fn(i32) + Send + Sync + 'static) -> Option<Self> {
            let _ = HOTKEY_CALLBACK.set(Box::new(on_hotkey));
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    carbon_hotkey_handler,
                    1,
                    &spec,
                    std::ptr::null_mut(),
                    &mut handler_ref,
                )
            };
            if status != NO_ERR {
                tracing::warn!("Carbon InstallEventHandler failed with status {status}");
                return None;
            }
            Some(Self {
                registered: BTreeMap::new(),
            })
        }

        pub(crate) fn register(&mut self, id: i32, modifiers: u32, wx_key: u32) -> bool {
            self.unregister(id);
            let Some(mac_key) = wx_to_macos_keycode(wx_key) else {
                tracing::warn!("Unsupported macOS hotkey keycode {wx_key}");
                return false;
            };
            let carbon_mods = aw_to_carbon_modifiers(modifiers);
            let hk_id = EventHotKeyID {
                signature: HOTKEY_SIGNATURE,
                id: id as u32,
            };
            let mut hk_ref: EventHotKeyRef = std::ptr::null_mut();
            let status = unsafe {
                RegisterEventHotKey(
                    mac_key,
                    carbon_mods,
                    hk_id,
                    GetApplicationEventTarget(),
                    0,
                    &mut hk_ref,
                )
            };
            if status != NO_ERR || hk_ref.is_null() {
                tracing::warn!(
                    "Carbon RegisterEventHotKey failed (status={status}, key={mac_key:#x}, mods={carbon_mods:#x})"
                );
                return false;
            }
            self.registered.insert(id, hk_ref);
            true
        }

        pub(crate) fn unregister(&mut self, id: i32) {
            if let Some(hk_ref) = self.registered.remove(&id) {
                unsafe {
                    UnregisterEventHotKey(hk_ref);
                }
            }
        }
    }

    impl Drop for HotkeyManager {
        fn drop(&mut self) {
            for (_, hk_ref) in std::mem::take(&mut self.registered) {
                unsafe {
                    UnregisterEventHotKey(hk_ref);
                }
            }
        }
    }
}
