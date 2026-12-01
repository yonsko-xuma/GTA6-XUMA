//! RDR2-inspired two-column F1 graphics & XUMA real-time control menu.
//!
//! 17 settings apply LIVE IN REAL TIME on the very next frame (zero restart!) and
//! auto-persist to `victory-settings.txt`. Only boot-level structural switches
//! (console profile, render resolution, DLSS render scale, mip-on-demand) require
//! `[R] SAVE & RESTART`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_DOWN, VK_ESCAPE, VK_F1, VK_LBUTTON, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::font::{encode_rgb, glyph, pixel_bytes};
use super::{Host, HostList, transition};

const VK_Q: u16 = 0x51;
const VK_E: u16 = 0x45;
const VK_R: u16 = 0x52;
const VK_P: u16 = 0x50;
const VK_T: u16 = 0x54;
const VK_X: u16 = 0x58;
const VK_INSERT: u16 = 0x2D;

const PANEL_W: u32 = 620;
const PANEL_H: u32 = 380;
const GLYPH_W: u32 = 5;
const CHAR_W: u32 = 6;
const UPLOADS: usize = 4;

const LEFT_X: u32 = 10;
const LEFT_W: u32 = 216;
const RIGHT_X: u32 = 234;
const RIGHT_W: u32 = 376;
const TABS_Y: u32 = 36;
const TABS_H: u32 = 20;
const LIST_Y: u32 = 62;
const ROW_H: u32 = 24;
const VISIBLE_ROWS: usize = 11;
const FOOTER_Y: u32 = 346;
const FOOTER_H: u32 = 24;

// XUMA Pause-Menu native dark glass palette (RGB8).
const COL_BG: [u8; 3] = [11, 13, 20];
const COL_CARD: [u8; 3] = [18, 22, 32];
const COL_CARD_ALT: [u8; 3] = [15, 18, 27];
const COL_BORDER: [u8; 3] = [44, 56, 78];
const COL_CRIMSON: [u8; 3] = [42, 205, 224];
const COL_CRIMSON_DARK: [u8; 3] = [16, 48, 60];
const COL_TEXT: [u8; 3] = [242, 242, 246];
const COL_MUTED: [u8; 3] = [148, 150, 168];
const COL_GREEN: [u8; 3] = [48, 206, 114];
const COL_AMBER: [u8; 3] = [236, 174, 42];
const COL_ORANGE: [u8; 3] = [235, 118, 44];
const COL_RED: [u8; 3] = [226, 62, 62];
const COL_BAR_BG: [u8; 3] = [36, 36, 48];
const COL_BTN_BG: [u8; 3] = [32, 32, 44];

const CONFIRM_PRELOAD: &str = "PRESS P AGAIN: PRELOAD ALL SHADERS (~10GB FREE DISK)";
const MFG: &str = "VICTORY_MFG_UNLOCKER";
const S_MODES: [(&str, &str); 2] = [("1080", "dlaa"), ("720", "quality")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Presets = 0,
    Video = 1,
    XumaMem = 2,
    Graphics = 3,
    System = 4,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Presets, "PRESETS"),
    (Tab::Video, "VIDEO"),
    (Tab::XumaMem, "XUMA MEM"),
    (Tab::Graphics, "GRAPHICS"),
    (Tab::System, "SYSTEM"),
];

struct Item {
    tab: Tab,
    var: &'static str,
    label: &'static str,
    values: &'static [(&'static str, &'static str)],
    live: bool,
    desc: [&'static str; 3],
}

struct Preset {
    name: &'static str,
    badge: &'static str,
    desc: [&'static str; 3],
    entries: &'static [(&'static str, &'static str)],
}

struct HardwareRec {
    est_vram_gb: u32,
    ram_gb: u32,
    threads: usize,
    preset_idx: usize,
    short_name: &'static str,
    reason: &'static str,
    recommended_fg: &'static str,
    fg_tag: &'static str,
}

const ON_UNSET: &[(&str, &str)] = &[("1", "ON"), ("", "OFF")];
const UNSET_ON: &[(&str, &str)] = &[("", "OFF"), ("1", "ON")];
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "0 OFF")];

#[rustfmt::skip]
const PRESETS: &[Preset] = &[
    Preset {
        name: "AUTO RECOMENDADO (ANALISE DO SEU PC)",
        badge: "SEU PC",
        desc: [
            "ANALISA SUA VRAM, RAM, CPU E GPU AUTOMATICAMENTE.",
            "SELECIONA RESOLUCAO, EVICT, ROOM E FG IDEAIS.",
            "ENTER / CLIQUE PARA APLICAR AO SEU HARDWARE!",
        ],
        entries: &[],
    },
    Preset {
        name: "8GB VRAM + 16GB RAM (SERIES S 720P LEVE)",
        badge: "8G/16G",
        desc: [
            "SERIES S 720P->1080P DLSS QUALITY + FG 2X.",
            "QUALIDADE VISUAL FULL (SEM VRS/CULL FORCADO)!",
            "EVICT 74% < ROOM 78% + CATCHUP ON + 2 WORKERS.",
        ],
        entries: &[
            ("VICTORY_MENU_CONSOLE", "series-s"),
            ("VICTORY_MENU_S_RES", "720"),
            ("VICTORY_MENU_DLSS", "quality"),
            ("VICTORY_MENU_FRAMEGEN", "2"),
            ("VICTORY_MENU_FG_TYPE", "auto"),
            ("VICTORY_LEVELS_ON_DEMAND", "0"),
            ("VICTORY_ALIAS_TARGETS", ""),
            ("VICTORY_WAVE_FOLDED", ""),
            ("VICTORY_BVH_MISS", "1"),
            ("VICTORY_NAN_SCRUB", "1"),
            ("VICTORY_TEXSPK_PASS_MS", "auto"),
            ("VICTORY_CPU_PROFILE", "auto"),
            ("VICTORY_TEXTURE_STAGE_MS", "16"),
            ("VICTORY_TEXTURE_CATCHUP", "1"),
            ("VICTORY_SLOT_EVICT_PERCENT", "74"),
            ("VICTORY_SLOT_EVICT_LOW_PERCENT", "66"),
            ("VICTORY_SAMPLED_EVICT", "auto"),
            ("VICTORY_RESIDENCY_HIGH", ""),
            ("VICTORY_ALLOCATOR_TRIM", "1"),
            ("VICTORY_CARD_BUFFERS_MB", ""),
            ("VICTORY_CARD_BUFFERS_MIN_KB", "512"),
            ("VICTORY_INPLACE", ""),
            ("VICTORY_TEXTURE_ROOM_PERCENT", "78"),
            ("VICTORY_TEXTURE_NO_WAIT", "1"),
            ("VICTORY_STREAMLINE_PRESENT", "1"),
            ("VICTORY_AMBIENT", "0.8"),
            ("VICTORY_AMBIENT_SPECULAR", ""),
            ("VICTORY_AMBIENT_AIR", "1"),
            ("VICTORY_VRS", ""),
            ("VICTORY_SHADOW_MAX", ""),
            ("VICTORY_SMALL_CULL", ""),
            ("VICTORY_LOD_SCALE", ""),
            ("VICTORY_QUIET_WAITS", ""),
            ("VICTORY_EARLY_DEPTH", "1"),
            ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
            ("VICTORY_WATER_LIGHT", ""),
            ("VICTORY_BVH_BUILDER", ""),
            ("VICTORY_SHADER_OPT", ""),
            ("VICTORY_RELAY", "2"),
            ("VICTORY_CARD_STEPS", "2"),
            ("VICTORY_INDIRECT_BATCH", "2"),
            ("VICTORY_PORT_CONSTANTS", ""),
        ],
    },
    Preset {
        name: "8GB VRAM + 32GB RAM (SERIES S 720P)",
        badge: "8G/32G",
        desc: [
            "SERIES S 720P->1080P DLSS QUALITY + FG 2X.",
            "QUALIDADE VISUAL FULL (TEXTURAS/CABELO/SOMBRAS)!",
            "EVICT 74% < ROOM 80% + 29.05 + AMBIENT TILED.",
        ],
        entries: &[
            ("VICTORY_MENU_CONSOLE", "series-s"),
            ("VICTORY_MENU_S_RES", "720"),
            ("VICTORY_MENU_DLSS", "quality"),
            ("VICTORY_MENU_FRAMEGEN", "2"),
            ("VICTORY_MENU_FG_TYPE", "auto"),
            ("VICTORY_LEVELS_ON_DEMAND", "0"),
            ("VICTORY_ALIAS_TARGETS", ""),
            ("VICTORY_WAVE_FOLDED", ""),
            ("VICTORY_BVH_MISS", "1"),
            ("VICTORY_NAN_SCRUB", "1"),
            ("VICTORY_TEXSPK_PASS_MS", "auto"),
            ("VICTORY_CPU_PROFILE", "auto"),
            ("VICTORY_TEXTURE_STAGE_MS", "16"),
            ("VICTORY_TEXTURE_CATCHUP", "0"),
            ("VICTORY_SLOT_EVICT_PERCENT", "74"),
            ("VICTORY_SLOT_EVICT_LOW_PERCENT", "66"),
            ("VICTORY_SAMPLED_EVICT", "auto"),
            ("VICTORY_RESIDENCY_HIGH", ""),
            ("VICTORY_ALLOCATOR_TRIM", "1"),
            ("VICTORY_CARD_BUFFERS_MB", ""),
            ("VICTORY_CARD_BUFFERS_MIN_KB", "512"),
            ("VICTORY_INPLACE", ""),
            ("VICTORY_TEXTURE_ROOM_PERCENT", "80"),
            ("VICTORY_TEXTURE_NO_WAIT", "1"),
            ("VICTORY_STREAMLINE_PRESENT", "1"),
            ("VICTORY_AMBIENT", "0.8"),
            ("VICTORY_AMBIENT_SPECULAR", ""),
            ("VICTORY_AMBIENT_AIR", "1"),
            ("VICTORY_VRS", ""),
            ("VICTORY_SHADOW_MAX", ""),
            ("VICTORY_SMALL_CULL", ""),
            ("VICTORY_LOD_SCALE", ""),
            ("VICTORY_QUIET_WAITS", ""),
            ("VICTORY_EARLY_DEPTH", "1"),
            ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
            ("VICTORY_WATER_LIGHT", ""),
            ("VICTORY_BVH_BUILDER", ""),
            ("VICTORY_SHADER_OPT", ""),
            ("VICTORY_RELAY", "2"),
            ("VICTORY_CARD_STEPS", "2"),
            ("VICTORY_INDIRECT_BATCH", "2"),
            ("VICTORY_PORT_CONSTANTS", ""),
        ],
    },
    Preset {
        name: "10-12GB VRAM (SERIES X 1080->1440P)",
        badge: "12GB+",
        desc: [
            "SERIES X 1080->1440P + DLSS BALANCED + FG 2X.",
            "QUALIDADE FULL + EVICT 76% < ROOM 84% + 12GB EVICT.",
            "ALTA FIDELIDADE SEM ESTOURO DE VRAM EM 10-12GB!",
        ],
        entries: &[
            ("VICTORY_MENU_CONSOLE", "series-x"),
            ("VICTORY_MENU_RES", "1080to1440"),
            ("VICTORY_MENU_DLSS", "balanced"),
            ("VICTORY_MENU_FRAMEGEN", "2"),
            ("VICTORY_MENU_FG_TYPE", "auto"),
            ("VICTORY_LEVELS_ON_DEMAND", "0"),
            ("VICTORY_ALIAS_TARGETS", ""),
            ("VICTORY_WAVE_FOLDED", ""),
            ("VICTORY_BVH_MISS", "1"),
            ("VICTORY_NAN_SCRUB", "1"),
            ("VICTORY_TEXSPK_PASS_MS", "auto"),
            ("VICTORY_CPU_PROFILE", "auto"),
            ("VICTORY_TEXTURE_STAGE_MS", "16"),
            ("VICTORY_TEXTURE_CATCHUP", "0"),
            ("VICTORY_SLOT_EVICT_PERCENT", "76"),
            ("VICTORY_SLOT_EVICT_LOW_PERCENT", "68"),
            ("VICTORY_SAMPLED_EVICT", "auto"),
            ("VICTORY_RESIDENCY_HIGH", ""),
            ("VICTORY_ALLOCATOR_TRIM", "1"),
            ("VICTORY_CARD_BUFFERS_MB", ""),
            ("VICTORY_CARD_BUFFERS_MIN_KB", "512"),
            ("VICTORY_INPLACE", ""),
            ("VICTORY_TEXTURE_ROOM_PERCENT", "84"),
            ("VICTORY_TEXTURE_NO_WAIT", "1"),
            ("VICTORY_STREAMLINE_PRESENT", "1"),
            ("VICTORY_AMBIENT", "0.8"),
            ("VICTORY_AMBIENT_SPECULAR", ""),
            ("VICTORY_AMBIENT_AIR", "1"),
            ("VICTORY_VRS", ""),
            ("VICTORY_SHADOW_MAX", ""),
            ("VICTORY_SMALL_CULL", ""),
            ("VICTORY_LOD_SCALE", ""),
            ("VICTORY_QUIET_WAITS", ""),
            ("VICTORY_EARLY_DEPTH", "1"),
            ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
            ("VICTORY_WATER_LIGHT", ""),
            ("VICTORY_BVH_BUILDER", ""),
            ("VICTORY_SHADER_OPT", ""),
            ("VICTORY_RELAY", "2"),
            ("VICTORY_CARD_STEPS", "2"),
            ("VICTORY_INDIRECT_BATCH", "2"),
            ("VICTORY_PORT_CONSTANTS", ""),
        ],
    },
    Preset {
        name: "16GB+ VRAM ULTRA (SERIES X 1440P)",
        badge: "16GB+",
        desc: [
            "SERIES X 1440P NATIVO + DLSS QUALITY + FG 2X.",
            "EVICT 84% < ROOM 88% + TEX PASS 16MS / STAGE 24MS.",
            "MAXIMA FIDELIDADE PARA GPUS DE 16-24GB VRAM!",
        ],
        entries: &[
            ("VICTORY_MENU_CONSOLE", "series-x"),
            ("VICTORY_MENU_RES", "1440"),
            ("VICTORY_MENU_DLSS", "quality"),
            ("VICTORY_MENU_FRAMEGEN", "2"),
            ("VICTORY_MENU_FG_TYPE", "auto"),
            ("VICTORY_LEVELS_ON_DEMAND", "0"),
            ("VICTORY_ALIAS_TARGETS", ""),
            ("VICTORY_WAVE_FOLDED", ""),
            ("VICTORY_BVH_MISS", "1"),
            ("VICTORY_NAN_SCRUB", "1"),
            ("VICTORY_TEXSPK_PASS_MS", "16"),
            ("VICTORY_CPU_PROFILE", "auto"),
            ("VICTORY_TEXTURE_STAGE_MS", "24"),
            ("VICTORY_TEXTURE_CATCHUP", "1"),
            ("VICTORY_SLOT_EVICT_PERCENT", "84"),
            ("VICTORY_SLOT_EVICT_LOW_PERCENT", "76"),
            ("VICTORY_SAMPLED_EVICT", "auto"),
            ("VICTORY_RESIDENCY_HIGH", ""),
            ("VICTORY_ALLOCATOR_TRIM", "1"),
            ("VICTORY_CARD_BUFFERS_MB", ""),
            ("VICTORY_CARD_BUFFERS_MIN_KB", "512"),
            ("VICTORY_INPLACE", ""),
            ("VICTORY_TEXTURE_ROOM_PERCENT", "88"),
            ("VICTORY_TEXTURE_NO_WAIT", "1"),
            ("VICTORY_STREAMLINE_PRESENT", "1"),
            ("VICTORY_AMBIENT", "0.8"),
            ("VICTORY_AMBIENT_SPECULAR", ""),
            ("VICTORY_AMBIENT_AIR", "1"),
            ("VICTORY_VRS", ""),
            ("VICTORY_SHADOW_MAX", ""),
            ("VICTORY_SMALL_CULL", ""),
            ("VICTORY_LOD_SCALE", ""),
            ("VICTORY_QUIET_WAITS", ""),
            ("VICTORY_EARLY_DEPTH", "1"),
            ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
            ("VICTORY_WATER_LIGHT", ""),
            ("VICTORY_BVH_BUILDER", ""),
            ("VICTORY_SHADER_OPT", ""),
            ("VICTORY_RELAY", "2"),
            ("VICTORY_CARD_STEPS", "2"),
            ("VICTORY_INDIRECT_BATCH", "2"),
            ("VICTORY_PORT_CONSTANTS", ""),
        ],
    },
    Preset {
        name: "LIVE TEXTURE BOOST (NO RESTART!)",
        badge: "100% LIVE",
        desc: [
            "APLICA NA HORA SEM PRECISAR REINICIAR!",
            "TEX PASS 16MS, EVICT 88%, TETO VRAM 88%,",
            "AMBIENT 0.8 + LIMPA VRAM IMEDIATAMENTE.",
        ],
        entries: &[
            ("VICTORY_TEXSPK_PASS_MS", "16"),
            ("VICTORY_TEXTURE_STAGE_MS", "24"),
            ("VICTORY_TEXTURE_CATCHUP", "1"),
            ("VICTORY_SLOT_EVICT_PERCENT", "88"),
            ("VICTORY_TEXTURE_ROOM_PERCENT", "88"),
            ("VICTORY_TEXTURE_NO_WAIT", "1"),
            ("VICTORY_AMBIENT", "0.8"),
            ("VICTORY_AMBIENT_AIR", "1"),
        ],
    },
];

#[rustfmt::skip]
const ITEMS: &[Item] = &[
    // --- VIDEO ---
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_FRAMEGEN", label: "FRAME GENERATION",
        values: &[("0", "OFF"), ("2", "2X"), ("3", "3X"), ("4", "4X"), ("5", "5X"), ("6", "6X")],
        live: false, // live() returns true automatically whenever started with FG ready/on
        desc: ["MULTIPLIES SHOWN FRAMES VIA STREAMLINE.", "APPLIES LIVE WHEN STARTED WITH FG ON.", "2X RECOMMENDED ON RTX 40 CARDS."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_DLSS_PRESET", label: "DLSS MODEL",
        values: &[("", "DEFAULT"), ("k", "MODEL K"), ("j", "MODEL J"), ("m", "MODEL M"), ("l", "MODEL L")],
        live: true,
        desc: ["SWITCHES DLSS TRANSFORMER/CNN MODEL LIVE!", "MODEL K/J GIVE CRISPER TEXTURES & EDGES.", "APPLIES INSTANTLY ON NEXT FRAME."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP",
        values: &[("1000", "UNLIMITED"), ("120", "120 FPS"), ("60", "60 FPS"), ("45", "45 FPS"), ("30", "30 FPS")],
        live: true,
        desc: ["BASE RENDER FPS LIMIT (BEFORE FG).", "30 CAP + 2X FG = SMOOTH LOCKED 60 FPS.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_FULLSCREEN", label: "BORDERLESS FULL",
        values: UNSET_ON,
        live: true,
        desc: ["TOGGLES BORDERLESS FULLSCREEN WINDOW.", "APPLIES INSTANTLY WITHOUT RESTART!", "SAVED FOR NEXT START TOO."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_DLSS", label: "DLSS SCALE MODE",
        values: &[("quality", "QUALITY"), ("balanced", "BALANCED"), ("performance", "PERFORMANCE"), ("dlaa", "DLAA"), ("off", "OFF")],
        live: false,
        desc: ["CHANGES INTERNAL RENDER RESOLUTION SCALE.", "QUALITY/BALANCED KEEP TEXTURES SHARP.", "NEEDS RESTART (R) - PATCHES RENDER TARGETS."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_CONSOLE", label: "CONSOLE PROFILE",
        values: &[("series-s", "SERIES S"), ("series-x", "SERIES X")],
        live: false,
        desc: ["SERIES S: FASTER, ~1.5GB LESS VRAM (8GB).", "SERIES X: 1440P ASSETS, HIGHER VRAM LOAD.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_S_RES", label: "SERIES S RES",
        values: &[("720", "720P (MIN)"), ("1080", "1080P (DLAA)")],
        live: false,
        desc: ["INTERNAL HEIGHT IN SERIES S (1080P OUT).", "MINIMO 720P (EVITA ARTEFATOS AZUIS E SUMICO).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_RES", label: "SERIES X OUTPUT",
        values: &[("1080to1440", "1080->1440"), ("1440", "2560X1440"), ("4k", "3840X2160")],
        live: false,
        desc: ["OUTPUT SIZE IN SERIES X MODE.", "1080->1440 SAVES SIGNIFICANT VRAM ON 8GB.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Video, var: "VICTORY_MENU_FG_TYPE", label: "FRAME GEN ENGINE",
        values: &[("auto", "AUTO"), ("dlss", "DLSS FG"), ("fsr", "FSR 3")],
        live: false,
        desc: ["AUTO PICKS DLSS FG ON RTX 40/50.", "FSR 3 FOR RTX 20/30 OR AMD GPUS.", "NEEDS RESTART (R)."],
    },

    // --- XUMA MEM (NEARLY ALL 100% LIVE!) ---
    Item {
        tab: Tab::XumaMem, var: "VICTORY_XAMC", label: "XUMA ADAPTIVE MEMORY",
        values: &[("auto", "AUTO"), ("balanced", "BALANCED"), ("performance", "PERFORMANCE"), ("compatibility", "COMPATIBILITY")],
        live: true,
        desc: ["XUMA ADAPTIVE CONTROLLER (HOT/DYN/COLD + REBAR).", "COMPATIBILITY = 100% V2.11.0 FALLBACK.", "APPLIES LIVE + LOGS [XUMA-UMA] TELEMETRY!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_CPU_PROFILE", label: "AUTO CPU PROFILE",
        values: &[("auto", "AUTO ADAPT"), ("perf", "MAX P-CORES"), ("balanced", "BALANCED"), ("eco", "ECO LOW CPU")],
        live: true,
        desc: ["AUTO-TUNES CPU WORKERS & TEX BUDGET BY", "LIVE CPU LOAD & P-CORES (E.G. I5-13600K).", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_TEXSPK_PASS_MS", label: "TEX PASS CAP (MS)",
        values: &[("auto", "AUTO CPU"), ("8", "8 MS (FAST)"), ("6", "6 MS (MAX FPS)"), ("12", "12 MS (BAL)"), ("16", "16 MS (SHARP)"), ("0", "UNLIMITED")],
        live: true,
        desc: ["AUTO CPU PICKS 12/8/5 MS BY CPU HEADROOM.", "USES IDLE P-CORES TO STREAM TEXTURES FAST!", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_SLOT_EVICT_PERCENT", label: "SLOT EVICT (VRAM)",
        values: &[("82", "82% BAL"), ("85", "85% MED"), ("88", "88% SAFE"), ("92", "92% HIGH"), ("0", "OFF (NO POP)")],
        live: true,
        desc: ["EVICTS IDLE TEXTURES ABOVE % VRAM.", "82% KEEPS VRAM BELOW 100% WITH FG 2X.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_TEXTURE_ROOM_PERCENT", label: "TEX VRAM CEILING",
        values: &[("78", "78% FG"), ("", "AUTO"), ("80", "80%"), ("84", "84%"), ("88", "88%"), ("92", "92% (SHARP)")],
        live: true,
        desc: ["MAX % OF DXGI BUDGET FOR TEXTURES.", "78% RESERVES VRAM FOR FG 2X + BUFFERS.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_TEXTURE_STAGE_MS", label: "TEX STAGE BUDGET",
        values: &[("16", "16 MS"), ("24", "24 MS"), ("12", "12 MS"), ("8", "8 MS")],
        live: true,
        desc: ["PER-PASS TEXTURE STAGING TIME LIMIT.", "PAIRS WITH TEX PASS CAP ABOVE.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_TEXTURE_CATCHUP", label: "FAST TEX CATCHUP",
        values: &[("0", "OFF (SMOOTH)"), ("1", "ON (3X BURST)")],
        live: true,
        desc: ["3X TEXTURE UPLOAD BURST ON HEAVY BACKLOG.", "TURN ON BRIEFLY TO LOAD FACES FAST,", "THEN OFF FOR MAX FPS - APPLIES LIVE!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_TEXTURE_NO_WAIT", label: "ASYNC TEX UPLOAD",
        values: ON_UNSET,
        live: true,
        desc: ["AVOIDS CPU STALLS WAITING FOR REMAPS.", "KEEP ON FOR SMOOTHER FRAME TIMES.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_ALLOCATOR_TRIM", label: "ALLOCATOR TRIM",
        values: ON_UNSET,
        live: true,
        desc: ["FREES OLD COMMAND ALLOCATORS EVERY 30S.", "KEEPS SYSTEM RAM COMMIT UNDER CONTROL.", "APPLIES INSTANTLY IN REAL TIME!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_LEVELS_ON_DEMAND", label: "TILED MIP MODE",
        values: &[("0", "HELD (BEST)"), ("1", "TILED (EXP)")],
        live: false,
        desc: ["HELD LEVELS USES ONLY 1.5GB VRAM CLEANLY!", "TILED MODE FRAGMENTS 64MB HEAPS & BLACK FACES.", "KEEP ON HELD (BEST) - NEEDS RESTART."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_SAMPLED_EVICT", label: "SMART VRAM EVICT",
        values: &[("", "AUTO (8GB SAFE)"), ("1", "ON (ALL GPUS)"), ("0", "OFF")],
        live: true,
        desc: ["RECLAIMS ~1.5-2GB DEAD BINDLESS TEXTURES ON 8GB!", "25S IDLE + >=64KB GUARD: ZERO FOLIAGE FLICKER!", "APPLIES LIVE ON NEXT SWEEP!"],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_ALIAS_TARGETS", label: "RT VRAM ALIASING",
        values: &[("", "OFF (NO BLOCKS)"), ("1", "ON (SAVES 1.5G)")],
        live: false,
        desc: ["29.03 DEFAULT OFF TO AVOID BLOCK ARTIFACTS.", "SMART VRAM EVICT RECLAIMS VRAM CLEANLY INSTEAD.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_RESIDENCY_HIGH", label: "VRAM RESIDENCY PIN",
        values: &[("", "OFF (SAFE)"), ("1", "ON (EXP 12GB+)")],
        live: false,
        desc: ["PINS RENDER TARGETS/DEPTH/BUFFERS IN VRAM.", "KEEP OFF ON 8GB (CAN CAUSE 0x8007000E PSO OOM).", "OPT-IN FOR 12GB+ GPUS - NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_MAX_TEX_DIM", label: "MAX TEX RESOLUTION",
        values: &[("", "AUTO (2048)"), ("0", "FULL (4K)"), ("2048", "2048 PX"), ("1024", "1024 PX"), ("512", "512 PX")],
        live: false,
        desc: ["TRIMS GIANT 4K/2K TOP MIPS ON 8GB GPUS.", "FACES & UI <=1024 STAY 100% NATIVE SHARP!", "AUTO=2048 WITH RT ALIASING - RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_GPU_DETILE", label: "GPU COMPUTE DETILE",
        values: &[("", "OFF (CPU)"), ("1", "ON (GPU CS)")],
        live: false,
        desc: ["MOVES SCARLETT TEXTURE DETILING TO GPU", "COMPUTE SHADER (NEW IN 29.01 - TEST A/B!).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_LAZY_COMPARE_MB", label: "LAZY HEAP COMPARE",
        values: &[("", "OFF"), ("64", "64 MB+"), ("128", "128 MB+")],
        live: false,
        desc: ["SKIPS FULL 174MB HEAP HASH EVERY SUBMIT.", "CUTS 2.2 GB/FRAME GPU READS (NEW IN 29.01).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_PORT_CBV", label: "CBV ZERO-COPY PORT",
        values: &[("", "OFF"), ("1", "ON (0 COPY)")],
        live: false,
        desc: ["READS CONSTANT BUFFERS IN-PLACE AS RAW SRV.", "SKIPS ~23,000 CBV COPIES/FRAME (NEW 29.01).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_CARD_BUFFERS_MB", label: "CARD BUFFER CAP",
        values: &[("", "AUTO 1152 MB"), ("768", "768 MB"), ("1024", "1024 MB"), ("1152", "1152 MB"), ("1408", "1408 MB")],
        live: false,
        desc: ["GDDR6 VRAM FOR COMPUTE/SKINNING BUFFERS.", "MOVES HEAVY PASSES OFF PCIE (UP TO 200X!).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_WINDOWS_BAR_MB", label: "REBAR WINDOWS MB",
        values: &[("", "AUTO 896 MB"), ("0", "OFF"), ("512", "512 MB"), ("768", "768 MB"), ("896", "896 MB"), ("1024", "1024 MB")],
        live: false,
        desc: ["DIRECT GDDR6 GPU_UPLOAD VIA RESIZABLE BAR.", "MOVES VERTEX/INDEX/CONST WINDOWS OFF PCIE!", "ZERO EXTRA RAM COPY - NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_WC_BAR", label: "REBAR WC BUFFERS",
        values: &[("", "OFF (SAFE)"), ("1", "ON (EXP)")],
        live: false,
        desc: ["EXPERIMENTAL: WC BUFFERS IN REBAR VRAM.", "MAY FLASH EXPOSURE INDOORS - KEEP OFF.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_CARD_WINDOWS_MB", label: "VRAM WINDOWS CAP",
        values: &[("", "AUTO 640 MB"), ("384", "384 MB"), ("512", "512 MB"), ("640", "640 MB"), ("768", "768 MB"), ("0", "OFF")],
        live: false,
        desc: ["FALLBACK GDDR6 WINDOW POOL WHEN REBAR OFF.", "640 MB MOVES HOT GEOMETRY OFF PCIE BUS!", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_WINDOW_KB", label: "WINDOW GRID SIZE",
        values: &[("1024", "1 MB (OPT)"), ("512", "512 KB"), ("2048", "2 MB"), ("4096", "4 MB (STD)")],
        live: false,
        desc: ["1 MB + TAILS CUTS WASTED SHARED RAM ~2 GB", "AND PACKS 2-4X MORE DATA INTO VRAM WINDOWS!", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::XumaMem, var: "VICTORY_INPLACE", label: "IN-PLACE OVERFLOW",
        values: &[("1", "ON (LOW RAM)"), ("0", "OFF")],
        live: false,
        desc: ["OPENS OVERFLOW READ WINDOWS IN-PLACE (UMA).", "ZERO DUPLICATE RAM & ZERO CPU REFRESH COPY!", "NEEDS RESTART (R)."],
    },

    // --- GRAPHICS ---
    Item {
        tab: Tab::Graphics, var: "VICTORY_AMBIENT", label: "AMBIENT LIGHT EST",
        values: &[("0.8", "0.8 BAL"), ("1", "1.0 BRIGHT"), ("0.5", "0.5 DARK"), ("", "OFF")],
        live: true,
        desc: ["INDIRECT GLOBAL ILLUMINATION ESTIMATE.", "WATCH LIGHTING CHANGE BEHIND THIS MENU!", "APPLIES INSTANTLY ON NEXT FRAME!"],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_AMBIENT_SPECULAR", label: "REFLECTION EST",
        values: ON_UNSET,
        live: true,
        desc: ["SCREEN-SPACE SPECULAR REFLECTION PASS.", "TURN OFF FOR EXTRA GPU FPS IMMEDIATELY!", "APPLIES INSTANTLY ON NEXT FRAME!"],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_AMBIENT_AIR", label: "FOG / AIR CAP",
        values: &[("1.5", "1.5"), ("1", "1.0"), ("2", "2.0"), ("", "NONE")],
        live: true,
        desc: ["CAPS VOLUMETRIC FOG BRIGHTNESS.", "TEST DIFFERENT VALUES LIVE IN REAL TIME!", "APPLIES INSTANTLY ON NEXT FRAME!"],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_VRS", label: "VRS TIER 2 (GDKX)",
        values: &[("", "AUTO (TITLE)"), ("2x1", "BOOST 2X1 (+FPS)"), ("2x2", "BOOST 2X2 (MAX)"), ("0", "OFF")],
        live: true,
        desc: ["HARDWARE VARIABLE RATE SHADING ON RTX GPUS!", "AUTO FORWARDS CONSOLE VRS; 2X1/2X2 BOOSTS FPS.", "APPLIES LIVE ON NEXT FRAME!"],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_MAX_TEX_DIM", label: "SMART MIP CAP (VRAM)",
        values: &[("", "AUTO (SMART)"), ("2048", "2048 (HIGH)"), ("1024", "1024 (8GB BAL)"), ("512", "512 (MAX FPS)"), ("0", "OFF (4K NATIVE)")],
        live: true,
        desc: ["TRIMS GIANT 4K/2K WORLD TEXTURE MIP 0 TO CUT", "VRAM/PCIE SPILL ON 8-12 GB GPUS (UI/RT UNTOUCHED).", "APPLIES LIVE TO STREAMED TEXTURES (F8 FLUSHES)!"],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_MOTION_BLUR", label: "MOTION BLUR",
        values: &[("", "OFF (SHARP+FPS)"), ("1", "ON (CONSOLE)")],
        live: false,
        desc: ["SKIPS CS_MotionBlurDownSample* FOR EXTRA FPS", "AND REMOVES BLOCKY CAMERA-TURN SMEARS!", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_SHADOW_MAX", label: "SHADOW MAP CAP",
        values: &[("", "AUTO (4096)"), ("2048", "2048 (HIGH)"), ("1024", "1024 (+GPU FPS)"), ("512", "512 (MAX FPS)")],
        live: false,
        desc: ["CAPS SHADOW MAP RESOLUTION (KLBF/HYDRA).", "ZERO IMPACT ON CHARACTER/WORLD TEXTURES!", "1024 SAVES GPU TIME - NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_SMALL_CULL", label: "SMALL PROP CULL",
        values: &[("", "AUTO (TITLE)"), ("1.5", "1.5 (LIGHT)"), ("2.0", "2.0 (BAL +FPS)"), ("3.0", "3.0 (MAX FPS)")],
        live: false,
        desc: ["CULLS TINY DISTANT PROPS TO CUT 7900+ DRAWS.", "ZERO IMPACT ON NEARBY CARS/PEDS/TEXTURES!", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_LOD_SCALE", label: "WORLD DETAIL LOD",
        values: &[("", "AUTO (1000M)"), ("0.65", "0.65 (650M +FPS)"), ("0.5", "0.50 (500M)"), ("0.35", "0.35 (MAX FPS)")],
        live: false,
        desc: ["ADJUSTS FAR GEOMETRY DETAIL DISTANCE.", "TEXTURES STAY 100% SHARP! CUTS STREET DRAWS.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_VEHICLE_LOD_BIAS", label: "VEHICLE LOD BIAS",
        values: &[("", "AUTO (0)"), ("1", "+1 (FASTER)"), ("2", "+2 (MAX FPS)")],
        live: false,
        desc: ["SIMPLIFIES DISTANT TRAFFIC TRIANGLES SOONER.", "NEARBY VEHICLES & TEXTURES STAY FULL DETAIL!", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_NARROW_BARRIERS", label: "NARROW GPU BARRIERS",
        values: &[("", "OFF (SAFE)"), ("1", "ON (+GPU FPS)")],
        live: false,
        desc: ["REPLACES ~1000 GLOBAL GPU WAITS/FRAME WITH", "TARGETED BARRIERS (+3-10% GPU ON RTX).", "EXPERIMENTAL: TURN OFF IF FLICKER - RESTART."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_QUIET_WAITS", label: "QUIET GPU WAITS",
        values: &[("", "OFF (SAFE)"), ("1", "ON (+GPU FPS)")],
        live: false,
        desc: ["SKIPS DUPLICATE GPU BARRIERS WHEN NOTHING", "WROTE BETWEEN THEM (PAIR WITH NARROW).", "EXPERIMENTAL: TURN OFF IF FLICKER - RESTART."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_EARLY_DEPTH", label: "EARLY DEPTH TEST",
        values: ON_UNSET,
        live: false,
        desc: ["KEEPS CONSOLE EARLY-Z REJECTION.", "SAVES PIXEL SHADER WORK. KEEP ON.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_WAVE_FOLDED", label: "WAVE64 FOLDING",
        values: &[("", "AUTO (29.03 SMART)"), ("0", "OFF (MAX FPS)"), ("1", "FULL (SLOW)")],
        live: false,
        desc: ["29.03 SMART FOLDING: HIGH FPS + NO TREE FLICKER!", "ONLY FOLDS THE ~1/3 SHADERS THAT NEED IT.", "KEEP AUTO! FULL (1) CAN DROP FPS. NEEDS RESTART."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_BVH_MISS", label: "NO PURPLE PLANTS",
        values: &[("1", "ON"), ("0", "OFF")],
        live: false,
        desc: ["CLEAN RAY MISS WHEN BVH BUILDER IS OFF.", "ELIMINATES PURPLE/MAGENTA FOLIAGE (29.01).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_NAN_SCRUB", label: "NAN BLACK SCRUB",
        values: &[("1", "ON"), ("0", "OFF")],
        live: false,
        desc: ["SCRUBS NAN/INF IN COLOUR TARGETS.", "STOPS BLACK BLOBS SPREAD BY DLSS/BLOOM.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_LEAVE_OUT", label: "FACES & HEAT HAZE",
        values: &[("02384a60fda6f2d0,731a39171b568298", "FAST (BOTH OFF)"), ("731a39171b568298", "FACES FIX ON"), ("", "RUN ALL")],
        live: false,
        desc: ["FACES FIX ON ENABLES FACIAL MESH RELOCATION.", "FAST SKIPS BOTH FOR EXTRA FPS.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_WATER_LIGHT", label: "WATER LIGHT PASS",
        values: &[("", "OFF (CLEAN)"), ("1", "ON (GLITCHY)")],
        live: false,
        desc: ["EXPERIMENTAL WATER LIGHTING PASS.", "KEEP OFF TO AVOID DARK GREEN BLOCKS.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_BVH_BUILDER", label: "RAY TRACING (BVH)",
        values: UNSET_ON,
        live: false,
        desc: ["WARNING: DESTROYS FPS & VRAM ON 8GB!", "EATS +3 GB VRAM AND DROPS TO ~3 FPS.", "ALWAYS KEEP OFF ON 8GB CARDS."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_RELAY", label: "RELAY PIPELINE",
        values: STAGES,
        live: false,
        desc: ["COMMAND RELAY STAGING LEVEL.", "ALWAYS KEEP AT 2 FOR MAX FPS.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_CARD_STEPS", label: "CARD STEPS",
        values: STAGES,
        live: false,
        desc: ["GPU STEP PIPELINING DEPTH (KEEP AT 2).", "NEEDS RESTART (R).", ""],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_INDIRECT_BATCH", label: "INDIRECT BATCH",
        values: STAGES,
        live: false,
        desc: ["BATCHES EXECUTE-INDIRECT DRAWS (KEEP 2).", "NEEDS RESTART (R).", ""],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_SHADER_OPT", label: "SHADER OPT (LICM)",
        values: &[("", "29.01 STD (447)"), ("511", "ALL + 128B (511)")],
        live: false,
        desc: ["NEW 29.01 DXIL LICM + BARRIER ELIMINATION!", "511 ADDS 128-BIT VECTORIZED LOADS (ADA).", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::Graphics, var: "VICTORY_PORT_CONSTANTS", label: "CONSTANTS IN PLACE",
        values: UNSET_ON,
        live: false,
        desc: ["MAPS 185MB 32B CONSTANT HEAP IN-PLACE.", "SKIPS CPU->GPU CONSTANT COPIES (TEST A/B).", "NEEDS RESTART (R)."],
    },

    // --- SYSTEM ---
    Item {
        tab: Tab::System, var: "VICTORY_LOCALE", label: "GAME LANGUAGE",
        values: &[
            ("", "AUTO (WINDOWS)"),
            ("pt-BR", "PORTUGUES (BR)"),
            ("en-US", "ENGLISH (US)"),
            ("es-ES", "ESPANOL (ES)"),
            ("es-MX", "ESPANOL (MX)"),
            ("fr-FR", "FRANCAIS"),
            ("de-DE", "DEUTSCH"),
            ("it-IT", "ITALIANO"),
            ("pl-PL", "POLSKI"),
            ("ru-RU", "RUSSIAN (RU)"),
            ("ja-JP", "JAPANESE (JA)"),
            ("ko-KR", "KOREAN (KO)"),
            ("zh-CN", "CHINESE SIMP"),
            ("zh-TW", "CHINESE TRAD"),
        ],
        live: false,
        desc: ["GAME AUDIO/SUBTITLE/MENU LOCALE (XPACKAGE).", "AUTO FOLLOWS YOUR WINDOWS SYSTEM LANGUAGE.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::System, var: "VICTORY_CONTROLS", label: "CONTROLE / INPUT",
        values: &[
            ("", "AUTO DETECT"),
            ("keyboard", "TECLADO+MOUSE"),
            ("xbox", "XBOX (XINPUT)"),
            ("playstation", "PLAYSTATION"),
            ("nintendo", "NINTENDO"),
            ("generic", "GENERICO USB"),
        ],
        live: true,
        desc: ["SELECIONA OU DETECTA CONTROLE EM TEMPO REAL!", "SUPORTA TECLADO, XBOX, PS4/PS5, SWITCH, USB.", "APLICA AO VIVO SEM REINICIAR!"],
    },
    Item {
        tab: Tab::System, var: "VICTORY_PROMPTS", label: "LAYOUT NA TELA",
        values: &[
            ("", "AUTO (CONTROLE)"),
            ("keys", "TECLADO+MOUSE"),
            ("xbox", "XBOX (A/B/X/Y)"),
            ("playstation", "PS (X/O/SQ/TR)"),
            ("nintendo", "NINTENDO (B/A)"),
            ("generic", "GENERICO (1-12)"),
        ],
        live: false,
        desc: ["MUDA OS ICONES DE BOTOES EXIBIDOS NO HUD!", "AUTO SEGUE O CONTROLE CONECTADO AO INICIAR.", "PRECISA REINICIAR (R) PARA RECARREGAR HUD."],
    },
    Item {
        tab: Tab::System, var: "VICTORY_FPS_LINE", label: "TOP-LEFT FPS BAR",
        values: &[("1", "ON"), ("0", "OFF")],
        live: true,
        desc: ["SHOWS FPS + FG + XUMA VRAM BAR IN CORNER.", "APPLIES INSTANTLY IN REAL TIME!", ""],
    },
    Item {
        tab: Tab::System, var: "VICTORY_PANEL", label: "STATS PANEL (F3)",
        values: &[("0", "OFF"), ("1", "ON")],
        live: true,
        desc: ["FULL DIAGNOSTIC OVERLAY PANEL (F3).", "APPLIES INSTANTLY IN REAL TIME!", ""],
    },
    Item {
        tab: Tab::System, var: "VICTORY_GPU_PROFILE", label: "GPU PASS PROFILER",
        values: &[("", "OFF"), ("1", "ON (TOP 10)")],
        live: true,
        desc: ["MEASURES REAL PER-PASS GPU MS VIA D3D12", "TIMESTAMPS. SHOWS #1 IN F3 + TOP-10 IN LOG.", "ZERO COST WHEN OFF - APPLIES LIVE!"],
    },
    Item {
        tab: Tab::System, var: "VICTORY_NATIVE_MOUSE", label: "NATIVE 1:1 MOUSE",
        values: &[("", "ON (1:1 AIM)"), ("0", "OFF (LEGACY)")],
        live: false,
        desc: ["RAW 1:1 MOUSE CAMERA AIM + DRIVING CONTROLS.", "NEW IN 29.01! F9 TOGGLES CURSOR LOCK.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::System, var: "VICTORY_VEHICLE_AUTO_CENTER", label: "VEHICLE AUTO-CAM",
        values: &[("", "OFF (FREE CAM)"), ("1", "ON (STOCK)")],
        live: false,
        desc: ["BYPASSES VEHICLE CAMERA AUTO-CENTER (F8).", "NEEDS RESTART (R).", ""],
    },
    Item {
        tab: Tab::System, var: "VICTORY_MOUSE_CAPTURE", label: "MOUSE CAPTURE",
        values: UNSET_ON,
        live: true,
        desc: ["CONFINES MOUSE INSIDE GAME WINDOW.", "APPLIES INSTANTLY IN REAL TIME!", ""],
    },
    Item {
        tab: Tab::System, var: "VICTORY_MNK", label: "MOUSE & KEYBOARD",
        values: UNSET_ON,
        live: false,
        desc: ["NEW 28.03 NATIVE M&K PLAY MODE.", "USES BINDINGS.INI IN LOCALAPPDATA/VICTORY.", "NEEDS RESTART (R)."],
    },
    Item {
        tab: Tab::System, var: "VICTORY_IME_ENGLISH", label: "ENGLISH KEYBOARD",
        values: UNSET_ON,
        live: false,
        desc: ["FORCES EN-US KEYBOARD LAYOUT.", "NEEDS RESTART (R).", ""],
    },
    Item {
        tab: Tab::System, var: MFG, label: "MFG UNLOCKER MOD",
        values: UNSET_ON,
        live: false,
        desc: ["3RD-PARTY MOD FOR RTX 20/30 ONLY.", "KEEP OFF ON RTX 40/50 (NATIVE FG).", "NEEDS RESTART (R)."],
    },
];

fn get(var: &str) -> String {
    if var == "VICTORY_SLOT_EVICT_PERCENT" {
        if std::env::var_os("VICTORY_SLOT_EVICT").is_some_and(|v| v == "0" || v.is_empty()) {
            return "0".to_owned();
        }
        return std::env::var(var).unwrap_or_else(|_| "92".to_owned());
    }
    std::env::var(var).unwrap_or_default()
}

pub(crate) fn warmup_seconds() -> Option<u64> {
    get("VICTORY_WARMUP_RESTART").parse().ok().filter(|s| *s > 0)
}

/// Controller navigation hook exported via `host::settings_pad_capture`.
pub fn settings_pad_capture() -> (bool, bool) {
    let open = crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed);
    (open, false)
}

/// Controller key injection hook exported via `host::settings_pad_key`.
pub fn settings_pad_key(key: Option<u16>) {
    if let Some(vk) = key {
        events().lock().unwrap_or_else(|e| e.into_inner()).push(InputEvent::Key(vk));
    }
}

pub(crate) fn warmup_notice(seconds: u64) -> Vec<String> {
    vec![
        "FIRST START OF THIS VERSION: A ONE-TIME WARM-UP".to_owned(),
        format!("THE GAME RESTARTS BY ITSELF IN ABOUT {seconds} SECONDS"),
        "THIS HAPPENS ONCE PER NEW VERSION, AND IS NEEDED:".to_owned(),
        "WITHOUT IT THE FIRST RUN STAYS AT ABOUT 14 FPS".to_owned(),
        String::new(),
    ]
}

fn new_console(command_line: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
    let mut line: Vec<u16> = command_line.encode_utf16().chain(Some(0)).collect();
    // SAFETY: plain zeroed Win32 structs.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: null-terminated writable UTF-16 command line; no inherited handles.
    let made = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NEW_CONSOLE,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if made == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: close handles returned by CreateProcessW once.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

fn live(item: &Item) -> bool {
    item.live || (item.var == "VICTORY_MENU_FRAMEGEN" && crate::streamline::framegen_live())
}

fn fps_line_on() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| AtomicBool::new(std::env::var_os("VICTORY_FPS_LINE").is_none_or(|v| v != "0")))
}

fn fps_line() -> Option<String> {
    if !fps_line_on().load(Ordering::Relaxed) || super::panel::shown().load(Ordering::Relaxed) {
        return None;
    }
    let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    let base = match crate::streamline::shown_per_frame() {
        1 => format!("FPS {fps:.1}"),
        per => format!("FPS {fps:.1} FG {:.0}", fps * f64::from(per)),
    };
    let sys = crate::cores::system_telemetry();
    let ram_g = sys.ram_used_mb as f64 / 1024.0;
    let snap = crate::xuma_bridge::overlay_snapshot();
    if snap.active && snap.vram_budget_mb > 0 {
        Some(format!(
            "{base} | CPU {}% | RAM {ram_g:.1}G | VRAM {:.1}/{:.1}G | F1",
            sys.sys_cpu_pct,
            snap.vram_used_mb as f64 / 1024.0,
            snap.vram_budget_mb as f64 / 1024.0
        ))
    } else {
        Some(format!("{base} | CPU {}% | RAM {ram_g:.1}G | F1", sys.sys_cpu_pct))
    }
}

fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

fn shown_value(item: &Item, value: &str) -> String {
    match index_of(item, value) {
        Some(i) => item.values[i].1.to_owned(),
        None if value.is_empty() => "DEFAULT".to_owned(),
        None => value.to_ascii_uppercase(),
    }
}

#[derive(Clone, Copy)]
enum InputEvent {
    Key(u16),
    Click { nx: f32, ny: f32 },
}

fn events() -> &'static Mutex<Vec<InputEvent>> {
    static EVENTS: OnceLock<Mutex<Vec<InputEvent>>> = OnceLock::new();
    EVENTS.get_or_init(|| {
        let _ = std::thread::Builder::new().name("xuma-menu-input".into()).spawn(|| {
            const WATCHED: [u16; 17] = [
                VK_F1, VK_INSERT, VK_ESCAPE, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_TAB, VK_BACK,
                VK_Q, VK_E, VK_R, VK_P, VK_T, VK_X, VK_LBUTTON,
            ];
            let mut was = [false; WATCHED.len()];
            loop {
                std::thread::sleep(Duration::from_millis(10));
                let fg = unsafe { GetForegroundWindow() };
                let mut process = 0;
                // SAFETY: plain Win32 query.
                unsafe { GetWindowThreadProcessId(fg, &mut process) };
                let ours = process == std::process::id();
                let menu_open = crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed);
                for (i, &vk) in WATCHED.iter().enumerate() {
                    // SAFETY: plain key state query.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                    if down && !was[i] {
                        if vk == VK_LBUTTON {
                            if menu_open {
                                let mut pt = POINT::default();
                                let mut rc = RECT::default();
                                // SAFETY: valid foreground HWND and stack structs.
                                let ok = unsafe {
                                    GetCursorPos(&mut pt).is_ok()
                                        && ScreenToClient(HWND(fg), &mut pt).as_bool()
                                        && GetClientRect(HWND(fg), &mut rc).is_ok()
                                };
                                if ok && rc.right > rc.left && rc.bottom > rc.top {
                                    let nx = (pt.x - rc.left) as f32 / (rc.right - rc.left) as f32;
                                    let ny = (pt.y - rc.top) as f32 / (rc.bottom - rc.top) as f32;
                                    if (0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny) {
                                        events().lock().unwrap_or_else(|e| e.into_inner()).push(InputEvent::Click { nx, ny });
                                    }
                                }
                            }
                        } else if vk == VK_F1 || vk == VK_INSERT || menu_open {
                            events().lock().unwrap_or_else(|e| e.into_inner()).push(InputEvent::Key(vk));
                        }
                    }
                    was[i] = down;
                }
            }
        });
        Mutex::new(Vec::new())
    })
}

struct Canvas {
    w: u32,
    h: u32,
    pixels: Vec<[u8; 3]>,
}

impl Canvas {
    fn new(w: u32, h: u32, fill: [u8; 3]) -> Self {
        Self { w, h, pixels: vec![fill; (w * h) as usize] }
    }

    #[inline]
    fn put(&mut self, x: u32, y: u32, col: [u8; 3]) {
        if x < self.w && y < self.h {
            self.pixels[(y * self.w + x) as usize] = col;
        }
    }

    fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, col: [u8; 3]) {
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        for py in y.min(self.h)..y1 {
            let row = (py * self.w) as usize;
            self.pixels[row + x.min(self.w) as usize..row + x1 as usize].fill(col);
        }
    }

    fn stroke_rect(&mut self, x: u32, y: u32, w: u32, h: u32, col: [u8; 3]) {
        if w == 0 || h == 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, col);
        self.fill_rect(x, y + h - 1, w, 1, col);
        self.fill_rect(x, y, 1, h, col);
        self.fill_rect(x + w - 1, y, 1, h, col);
    }

    fn text(&mut self, x: u32, y: u32, s: &str, col: [u8; 3]) {
        let mut cx = x;
        for b in s.bytes() {
            if cx + GLYPH_W > self.w {
                break;
            }
            let g = glyph(b.to_ascii_uppercase());
            for (row, &bits) in g.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                let py = y + row as u32;
                if py >= self.h {
                    break;
                }
                for col_i in 0..GLYPH_W {
                    if (bits >> (GLYPH_W - 1 - col_i)) & 1 != 0 {
                        self.put(cx + col_i, py, col);
                    }
                }
            }
            cx += CHAR_W;
        }
    }

    fn text_right(&mut self, right_x: u32, y: u32, s: &str, col: [u8; 3]) {
        let tw = (s.len() as u32) * CHAR_W;
        self.text(right_x.saturating_sub(tw), y, s, col);
    }

    fn text_clipped(&mut self, x: u32, y: u32, max_chars: usize, s: &str, col: [u8; 3]) {
        if s.len() <= max_chars {
            self.text(x, y, s, col);
        } else {
            let cut = max_chars.saturating_sub(2);
            let mut clipped = String::with_capacity(max_chars);
            clipped.extend(s.chars().take(cut));
            clipped.push_str("..");
            self.text(x, y, &clipped, col);
        }
    }

    fn encode_scaled(&self, format: DXGI_FORMAT, scale: u32, pitch: usize) -> Option<Vec<u8>> {
        let bpp = pixel_bytes(format)?;
        let out_h = (self.h * scale) as usize;
        let mut out = vec![0u8; pitch * out_h];
        let mut last_rgb = [255u8, 0, 255];
        let mut last_enc = ([0u8; 8], bpp);
        for y in 0..self.h {
            let top = pitch * (y * scale) as usize;
            let row_start = (y * self.w) as usize;
            for x in 0..self.w {
                let rgb = self.pixels[row_start + x as usize];
                if rgb != last_rgb {
                    last_enc = encode_rgb(format, rgb)?;
                    last_rgb = rgb;
                }
                let slice = &last_enc.0[..bpp];
                let base_x = (x * scale) as usize;
                for s in 0..scale as usize {
                    let at = top + (base_x + s) * bpp;
                    out[at..at + bpp].copy_from_slice(slice);
                }
            }
            for s in 1..scale as usize {
                out.copy_within(top..top + pitch, top + s * pitch);
            }
        }
        Some(out)
    }
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    used: bool,
}

// SAFETY: D3D12 resources are free-threaded; upload writes are serialized under the presenter lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> Option<Buffers> {
        let bpp = pixel_bytes(format)? as u32;
        let width = PANEL_W * scale;
        let height = PANEL_H * scale;
        let pitch = (width * bpp).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let uploads = (0..UPLOADS).map(|_| host.upload_buffer(bytes)).collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Buffers { format, scale, pitch, uploads, card: card?, turn: 0, fresh: false, used: false })
    }

    fn write_canvas(&mut self, canvas: &Canvas) {
        let Some(encoded) = canvas.encode_scaled(self.format, self.scale, self.pitch as usize) else {
            return;
        };
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: mapped upload buffer of exact encoded byte size.
        unsafe { std::ptr::copy_nonoverlapping(encoded.as_ptr(), self.uploads[self.turn].1, encoded.len()) };
        self.fresh = true;
    }
}

pub(super) struct Menu {
    values: Vec<String>,
    started: Vec<String>,
    tab: Tab,
    row: usize,
    scroll: usize,
    note: String,
    confirm_preload: bool,
    changed: bool,
    painted_hud: Option<String>,
    last_live_refresh: Instant,
    fps_history: Vec<u16>,
    last_fps_sample: Instant,
    last_back_size: (u32, u32),
    last_scale: u32,
    buffers: Option<Buffers>,
    failed: bool,
}

impl Menu {
    pub(super) fn new() -> Menu {
        let _ = events();
        if std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            crate::SETTINGS_MENU_OPEN.store(true, Ordering::Relaxed);
        }
        let values: Vec<String> = ITEMS.iter().map(|i| get(i.var)).collect();
        Menu {
            started: values.clone(),
            values,
            tab: Tab::Presets,
            row: 0,
            scroll: 0,
            note: String::new(),
            confirm_preload: false,
            changed: true,
            painted_hud: None,
            last_live_refresh: Instant::now(),
            fps_history: Vec::with_capacity(40),
            last_fps_sample: Instant::now(),
            last_back_size: (1920, 1080),
            last_scale: 2,
            buffers: None,
            failed: false,
        }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    fn tab_items(tab: Tab) -> Vec<usize> {
        ITEMS.iter().enumerate().filter(|(_, item)| item.tab == tab).map(|(i, _)| i).collect()
    }

    fn tab_len(&self) -> usize {
        if self.tab == Tab::Presets { PRESETS.len() } else { Self::tab_items(self.tab).len() }
    }

    /// Count of non-live settings that differ from boot (truly needing restart).
    fn restart_pending_count(&self) -> usize {
        ITEMS
            .iter()
            .enumerate()
            .filter(|(i, it)| !live(it) && self.values[*i] != self.started[*i])
            .count()
    }

    fn set_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.row = 0;
            self.scroll = 0;
            self.confirm_preload = false;
            self.changed = true;
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        let idx = (self.tab as isize + delta).rem_euclid(TABS.len() as isize) as usize;
        self.set_tab(TABS[idx].0);
    }

    fn ensure_scroll(&mut self) {
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + VISIBLE_ROWS {
            self.scroll = self.row + 1 - VISIBLE_ROWS;
        }
    }

    fn change(&mut self, i: usize, step: isize) {
        let item = &ITEMS[i];
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 { if step > 0 { 0 } else { n - 1 } } else { (now + step).rem_euclid(n) };
        self.values[i] = item.values[next as usize].0.to_owned();
        // Keep Series S picture size and DLSS scale synchronized when cycling Series S res.
        if item.var == "VICTORY_MENU_S_RES"
            && let Some((_, mode)) = S_MODES.iter().find(|(h, _)| *h == self.values[i])
            && let Some(dlss_i) = ITEMS.iter().position(|it| it.var == "VICTORY_MENU_DLSS")
            && self.values[dlss_i] != "off"
        {
            self.values[dlss_i] = (*mode).to_owned();
        }
        if live(item) {
            self.apply_live(i);
            let _ = self.save_quiet();
            self.note = format!("LIVE APPLIED: {} = {}", item.label, shown_value(item, &self.values[i]));
        } else {
            self.note = format!("STAGED: {} (PRESS R TO RESTART)", item.label);
        }
        self.confirm_preload = false;
        self.changed = true;
    }

    fn apply_preset(&mut self, idx: usize) {
        let actual_idx = if idx == 0 {
            let rec = Self::analyze_hardware(None);
            rec.preset_idx
        } else {
            idx
        };
        let Some(preset) = PRESETS.get(actual_idx) else { return };
        let mut live_applied = 0usize;
        let mut needs_restart = false;
        let rec_fg = if idx == 0 { Some(Self::analyze_hardware(None).recommended_fg) } else { None };
        for &(var, val) in preset.entries {
            let final_val = if var == "VICTORY_MENU_FRAMEGEN" {
                rec_fg.unwrap_or(val)
            } else {
                val
            };
            if let Some(i) = ITEMS.iter().position(|it| it.var == var) {
                let changed = self.values[i] != final_val;
                self.values[i] = final_val.to_owned();
                if live(&ITEMS[i]) {
                    self.apply_live(i);
                    live_applied += 1;
                } else if changed && self.values[i] != self.started[i] {
                    needs_restart = true;
                }
            }
        }
        // Preset 5 ("LIVE TEXTURE BOOST") also trims idle VRAM immediately!
        if actual_idx == 5 {
            super::trim_vram_now();
        }
        let _ = self.save_quiet();
        if idx == 0 {
            let rec = Self::analyze_hardware(None);
            if needs_restart {
                self.note = format!("AUTO PC: {} (PRESS R TO RESTART)", rec.short_name);
            } else {
                self.note = format!("AUTO PC APPLIED: {} ({live_applied} LIVE)", rec.short_name);
            }
        } else if needs_restart {
            self.note = format!("{live_applied} LIVE APPLIED - PRESS R FOR RES/CONSOLE");
        } else {
            self.note = format!("100% LIVE APPLIED ({live_applied} KNOBS) - NO RESTART!");
        }
        self.confirm_preload = false;
        self.changed = true;
    }

    fn apply_live(&self, i: usize) {
        let (var, value) = (ITEMS[i].var, &self.values[i]);
        // SAFETY: environment writes for live-read switches.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "VICTORY_DLSS_PRESET" => crate::streamline::set_live_preset(value),
            "VICTORY_MENU_FPS" => crate::frame::set_live_fps_cap(value.parse().unwrap_or(1000)),
            "VICTORY_FULLSCREEN" => super::set_live_fullscreen(value == "1"),
            "VICTORY_CPU_PROFILE" => crate::cores::set_live_cpu_profile(value),
            "VICTORY_TEXSPK_PASS_MS" => crate::draw::set_live_texspk_pass_ms(value),
            "VICTORY_TEXTURE_STAGE_MS" => crate::draw::set_live_texture_stage_ms(value.parse().unwrap_or(16)),
            "VICTORY_TEXTURE_CATCHUP" => crate::draw::set_live_texture_catchup(value == "1"),
            "VICTORY_TEXTURE_ROOM_PERCENT" => {
                crate::resource::set_live_room_percent(value.parse::<u64>().ok());
            }
            "VICTORY_SLOT_EVICT_PERCENT" => {
                let pct = value.parse::<u64>().unwrap_or(0);
                // Keep VICTORY_SLOT_EVICT env aligned too.
                unsafe { std::env::set_var("VICTORY_SLOT_EVICT", if pct > 0 { "1" } else { "0" }) };
                crate::resource::set_live_slot_evict((pct > 0).then_some(pct));
            }
            "VICTORY_TEXTURE_NO_WAIT" => crate::texture::set_live_no_wait(value == "1"),
            "VICTORY_ALLOCATOR_TRIM" => super::set_live_allocator_trim(value == "1"),
            "VICTORY_AMBIENT" => crate::ambient::set_live_ambient(value),
            "VICTORY_AMBIENT_SPECULAR" => crate::ambient::set_live_specular(value),
            "VICTORY_XAMC" => crate::xamc::set_live_mode(value),
            "VICTORY_AMBIENT_AIR" => crate::ambient::set_live_air(value),
            "VICTORY_VRS" => crate::draw::set_live_vrs(value),
            "VICTORY_MAX_TEX_DIM" => crate::resource::set_live_max_tex_dim(value),
            "VICTORY_SAMPLED_EVICT" => crate::sampled::set_live_evict(value),
            "VICTORY_CONTROLS" => crate::set_live_controls_mode(value),
            "VICTORY_FPS_LINE" => fps_line_on().store(value != "0", Ordering::Relaxed),
            "VICTORY_PANEL" => super::panel::shown().store(value == "1", Ordering::Relaxed),
            "VICTORY_GPU_PROFILE" => super::set_live_gpu_profile(value == "1"),
            _ => {}
        }
    }

    fn save_quiet(&mut self) -> bool {
        let Some(path) = std::env::var_os("VICTORY_MENU_FILE") else {
            return false;
        };
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        for (i, item) in ITEMS.iter().enumerate() {
            if self.values[i] == self.started[i] {
                continue;
            }
            if item.var == "VICTORY_SLOT_EVICT_PERCENT" {
                let pct = self.values[i].parse::<u64>().unwrap_or(0);
                kept.retain(|(k, _)| k != "VICTORY_SLOT_EVICT" && k != "VICTORY_SLOT_EVICT_PERCENT" && k != "VICTORY_SLOT_EVICT_LOW_PERCENT");
                if pct == 0 {
                    kept.push(("VICTORY_SLOT_EVICT".to_owned(), "0".to_owned()));
                } else {
                    kept.push(("VICTORY_SLOT_EVICT".to_owned(), "1".to_owned()));
                    kept.push(("VICTORY_SLOT_EVICT_PERCENT".to_owned(), pct.to_string()));
                    kept.push(("VICTORY_SLOT_EVICT_LOW_PERCENT".to_owned(), pct.saturating_sub(8).to_string()));
                }
                continue;
            }
            kept.retain(|(k, _)| k != item.var);
            kept.push((item.var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from("# Saved by the VIctory-XUMA F1 menu; applied over play defaults at every start.\r\n");
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        if std::fs::write(&path, text).is_ok() {
            for (i, it) in ITEMS.iter().enumerate() {
                if live(it) {
                    self.started[i] = self.values[i].clone();
                }
            }
            true
        } else {
            false
        }
    }

    fn save(&mut self) -> bool {
        if self.save_quiet() {
            self.started = self.values.clone();
            self.note = "SAVED TO VICTORY-SETTINGS.TXT".to_owned();
            self.changed = true;
            true
        } else {
            self.note = "NO SETTINGS FILE: START WITH VICTORY PLAY".to_owned();
            self.changed = true;
            false
        }
    }

    fn restart(&mut self, preload: bool) {
        let Some(play) = std::env::var_os("VICTORY_MENU_PLAY") else {
            self.note = "SAVED. START THE LAUNCHER AGAIN YOURSELF".to_owned();
            self.changed = true;
            return;
        };
        let play = play.to_string_lossy().replace('\'', "''");
        let args = get("VICTORY_MENU_ARGS");
        let command = format!(
            "Start-Sleep 3; {}& '{play}' {args}; if ($LASTEXITCODE) {{ Read-Host 'The start failed (see above). Press Enter to close this window' }}",
            if preload { "$env:VICTORY_PRELOAD='1'; " } else { "" }
        );
        match new_console(&format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"{}\"", command.replace('"', "\\\""))) {
            Ok(()) => {
                tracing::info!(command, preload, "settings menu: restarting");
                // SAFETY: immediate termination avoids Streamline DLL unload hang.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                    TerminateProcess(GetCurrentProcess(), 0);
                }
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: restart failed");
                self.note = "SAVED, BUT RESTART LAUNCH FAILED".to_owned();
                self.changed = true;
            }
        }
    }

    fn warmup(&mut self) {
        static BEGAN: OnceLock<Instant> = OnceLock::new();
        static DONE: AtomicBool = AtomicBool::new(false);
        let Some(seconds) = warmup_seconds() else { return };
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        if BEGAN.get_or_init(Instant::now).elapsed() < Duration::from_secs(seconds) {
            return;
        }
        DONE.store(true, Ordering::Relaxed);
        let mark = std::path::PathBuf::from(get("VICTORY_WARMUP_MARK"));
        if !mark.as_os_str().is_empty() {
            if let Some(dir) = mark.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&mark, "this victory.exe was warmed up (its first start, then a restart)\r\n");
        }
        tracing::info!(seconds, mark = %mark.display(), "first start of this victory.exe: warmed up; restarting");
        self.restart(false);
    }

    fn reset(&mut self) {
        if let Some(path) = std::env::var_os("VICTORY_MENU_FILE") {
            let _ = std::fs::remove_file(path);
        }
        self.confirm_preload = false;
        self.note = "SETTINGS FILE CLEARED - DEFAULTS ON NEXT START".to_owned();
        self.changed = true;
    }

    fn trigger_preload(&mut self) {
        if !self.confirm_preload {
            self.confirm_preload = true;
            self.note = CONFIRM_PRELOAD.to_owned();
            self.changed = true;
        } else if self.save() {
            self.restart(true);
        }
    }

    fn trigger_trim(&mut self) {
        super::trim_vram_now();
        self.note = "LIVE VRAM TRIM EXECUTED (IDLE POOLS FREED)".to_owned();
        self.changed = true;
    }

    fn handle_click(&mut self, nx: f32, ny: f32) {
        let (bw, bh) = self.last_back_size;
        let scale = self.last_scale.max(1);
        let pw = (PANEL_W * scale).min(bw);
        let ph = (PANEL_H * scale).min(bh);
        let ox = (bw.saturating_sub(pw)) / 2;
        let oy = (bh.saturating_sub(ph)) / 2;
        let px = (nx * bw as f32) as u32;
        let py = (ny * bh as f32) as u32;
        if px < ox || py < oy || px >= ox + pw || py >= oy + ph {
            return;
        }
        let lx = (px - ox) / scale;
        let ly = (py - oy) / scale;

        if lx >= RIGHT_X && lx < RIGHT_X + RIGHT_W && ly >= TABS_Y && ly < TABS_Y + TABS_H {
            let tab_w = RIGHT_W / TABS.len() as u32;
            let idx = ((lx - RIGHT_X) / tab_w).min((TABS.len() - 1) as u32) as usize;
            self.set_tab(TABS[idx].0);
            return;
        }

        if lx >= RIGHT_X && lx < RIGHT_X + RIGHT_W && ly >= LIST_Y && ly < LIST_Y + (VISIBLE_ROWS as u32 * ROW_H) {
            if self.tab == Tab::Presets {
                if ly >= LIST_Y + 4 {
                    let rel = ((ly - (LIST_Y + 4)) / 28) as usize;
                    if rel < PRESETS.len() {
                        self.row = rel;
                        self.apply_preset(rel);
                    }
                }
            } else {
                let rel_row = ((ly - LIST_Y) / ROW_H) as usize;
                let idx = self.scroll + rel_row;
                let items = Self::tab_items(self.tab);
                if let Some(&item_idx) = items.get(idx) {
                    self.row = idx;
                    let val_mid = RIGHT_X + RIGHT_W - 64;
                    let step = if lx >= RIGHT_X + RIGHT_W - 130 && lx < val_mid { -1 } else { 1 };
                    self.change(item_idx, step);
                }
            }
            return;
        }

        if ly >= FOOTER_Y && ly < FOOTER_Y + FOOTER_H && lx >= LEFT_X && lx < PANEL_W - LEFT_X {
            let total_w = PANEL_W - 2 * LEFT_X;
            let btn = (((lx - LEFT_X) * 6) / total_w).min(5);
            match btn {
                0 => self.trigger_trim(),
                1 => {
                    if self.save() {
                        self.restart(false);
                    }
                }
                2 => self.save_and_quit(),
                3 => self.trigger_preload(),
                4 => self.reset(),
                _ => {
                    crate::SETTINGS_MENU_OPEN.store(false, Ordering::Relaxed);
                    self.confirm_preload = false;
                    self.note.clear();
                    self.changed = true;
                }
            }
        }
    }

    fn save_and_quit(&mut self) {
        if self.save() {
            tracing::info!("settings menu: saved, closing the game");
            // SAFETY: ending this process after saving victory-settings.txt.
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                TerminateProcess(GetCurrentProcess(), 0);
            }
            std::process::exit(0);
        }
    }

    pub(super) fn frame(&mut self) {
        self.warmup();
        if self.last_fps_sample.elapsed() >= Duration::from_secs(1) {
            self.last_fps_sample = Instant::now();
            let fps_t = super::METER_FPS_TENTHS.load(Ordering::Relaxed);
            if fps_t > 0 {
                let sample = (fps_t / 10).min(240) as u16;
                if self.fps_history.len() >= 36 {
                    self.fps_history.remove(0);
                }
                self.fps_history.push(sample);
            }
        }

        let input = std::mem::take(&mut *events().lock().unwrap_or_else(|e| e.into_inner()));
        if input.is_empty() {
            return;
        }
        for ev in input {
            match ev {
                InputEvent::Click { nx, ny } if Self::open() => self.handle_click(nx, ny),
                InputEvent::Key(vk) => {
                    let open = Self::open();
                    let toggle_key = vk == VK_F1 || vk == VK_INSERT;
                    if toggle_key || (open && vk == VK_ESCAPE) {
                        crate::SETTINGS_MENU_OPEN.store(!open && toggle_key, Ordering::Relaxed);
                        self.note.clear();
                        self.confirm_preload = false;
                        self.changed = true;
                        continue;
                    }
                    if !open {
                        continue;
                    }
                    let count = self.tab_len();
                    if vk != VK_P {
                        self.confirm_preload = false;
                    }
                    match vk {
                        VK_TAB | VK_E => self.cycle_tab(1),
                        VK_Q => self.cycle_tab(-1),
                        VK_UP if count > 0 => {
                            self.row = (self.row + count - 1) % count;
                            self.ensure_scroll();
                            self.changed = true;
                        }
                        VK_DOWN if count > 0 => {
                            self.row = (self.row + 1) % count;
                            self.ensure_scroll();
                            self.changed = true;
                        }
                        VK_LEFT if self.tab != Tab::Presets => {
                            if let Some(&idx) = Self::tab_items(self.tab).get(self.row) {
                                self.change(idx, -1);
                            }
                        }
                        VK_RIGHT if self.tab != Tab::Presets => {
                            if let Some(&idx) = Self::tab_items(self.tab).get(self.row) {
                                self.change(idx, 1);
                            }
                        }
                        VK_RETURN => {
                            if self.tab == Tab::Presets {
                                self.apply_preset(self.row);
                            } else if let Some(&idx) = Self::tab_items(self.tab).get(self.row) {
                                self.change(idx, 1);
                            }
                        }
                        VK_T => self.trigger_trim(),
                        VK_R => {
                            if self.save() {
                                self.restart(false);
                            }
                        }
                        VK_X => self.save_and_quit(),
                        VK_P => self.trigger_preload(),
                        VK_BACK => self.reset(),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn val_of(&self, var: &str) -> &str {
        ITEMS
            .iter()
            .position(|it| it.var == var)
            .and_then(|i| self.values.get(i))
            .map(String::as_str)
            .unwrap_or("")
    }

    fn analyze_hardware(video_memory: Option<[u64; 4]>) -> HardwareRec {
        let snap = crate::xuma_bridge::overlay_snapshot();
        let sys = crate::cores::system_telemetry();
        let ram_gb = ((sys.ram_total_mb as f64) / 1024.0).round() as u32;
        let budget_mb = if snap.active && snap.vram_budget_mb > 0 {
            snap.vram_budget_mb
        } else if let Some([budget, _, _, _]) = video_memory {
            budget >> 20
        } else {
            7000
        };
        // DXGI budget is ~85-90% of physical VRAM (e.g. ~7000 MB on an 8 GB card, ~10500 MB on 12 GB, ~14500 MB on 16 GB).
        let est_vram_gb: u32 = if budget_mb >= 20_000 {
            24
        } else if budget_mb >= 13_500 {
            16
        } else if budget_mb >= 10_000 {
            12
        } else if budget_mb >= 8_500 {
            10
        } else if budget_mb >= 6_000 {
            8
        } else {
            6
        };
        let gpu_upper = snap.gpu_name.to_ascii_uppercase();
        let is_rtx = gpu_upper.contains("RTX");
        let is_rtx_50 = gpu_upper.contains("RTX 50");
        let is_rtx_40 = gpu_upper.contains("RTX 40");
        let recommended_fg: &'static str = if is_rtx_50 || is_rtx_40 || is_rtx { "2" } else { "0" };
        let fg_tag: &'static str = if is_rtx_50 || is_rtx_40 {
            "DLSS FG"
        } else if is_rtx {
            "FSR3 FG"
        } else {
            "NO FG"
        };

        let (preset_idx, short_name, reason) = if ram_gb <= 20 && est_vram_gb <= 8 {
            (1, "8GB/16GB (SERIES S 720P LEVE)", "POUPA VRAM E RAM")
        } else if ram_gb <= 20 {
            (2, "8GB/32GB (SERIES S 720P)", "LIMITADO PELA RAM (<=16G)")
        } else if est_vram_gb >= 16 {
            (4, "16GB+ ULTRA (SERIES X 1440P)", "FOLGA TOTAL VRAM/RAM")
        } else if est_vram_gb >= 10 {
            (3, "10-12GB (SERIES X 1080->1440)", "BOM EQUILIBRIO 10-12GB")
        } else {
            (2, "8GB/32GB (SERIES S 720P)", "IDEAL P/ 8GB VRAM + 32G")
        };

        HardwareRec {
            est_vram_gb,
            ram_gb,
            threads: sys.total_threads,
            preset_idx,
            short_name,
            reason,
            recommended_fg,
            fg_tag,
        }
    }

    fn active_profile_summary(&self) -> String {
        let console = if self.val_of("VICTORY_MENU_CONSOLE") == "series-x" {
            "SERIES X"
        } else {
            "SERIES S"
        };
        let res = if console == "SERIES X" {
            match self.val_of("VICTORY_MENU_RES") {
                "4k" => "4K",
                "1440" => "1440P",
                _ => "1080->1440P",
            }
        } else {
            match self.val_of("VICTORY_MENU_S_RES") {
                "1080" => "1080P",
                _ => "720P",
            }
        };
        let dlss = match self.val_of("VICTORY_MENU_DLSS") {
            "balanced" => "BAL",
            "performance" => "PERF",
            "dlaa" => "DLAA",
            "off" => "NO DLSS",
            _ => "QUAL",
        };
        let fg = match self.val_of("VICTORY_MENU_FRAMEGEN") {
            "" | "0" => "FG OFF".to_owned(),
            n => format!("FG {n}X"),
        };
        let tag = if self.matching_preset().is_none() { " [CUSTOM]" } else { "" };
        format!("{console} {res} {dlss} {fg}{tag}")
    }

    fn matching_preset(&self) -> Option<usize> {
        let console = self.val_of("VICTORY_MENU_CONSOLE");
        let s_res = self.val_of("VICTORY_MENU_S_RES");
        let x_res = self.val_of("VICTORY_MENU_RES");
        let dlss = self.val_of("VICTORY_MENU_DLSS");
        let room = self.val_of("VICTORY_TEXTURE_ROOM_PERCENT");
        let evict = self.val_of("VICTORY_SLOT_EVICT_PERCENT");
        if console == "series-x" && x_res == "1440" && (dlss.is_empty() || dlss == "quality") {
            Some(4)
        } else if console == "series-x" && (x_res.is_empty() || x_res == "1080to1440") && dlss == "balanced" {
            Some(3)
        } else if (console.is_empty() || console == "series-s")
            && (s_res.is_empty() || s_res == "720")
            && (dlss.is_empty() || dlss == "quality")
        {
            if room == "75" || room == "72" || evict == "78" || evict == "75" { Some(1) } else { Some(2) }
        } else {
            None
        }
    }

    fn render_full_menu(&self, video_memory: Option<[u64; 4]>) -> Canvas {
        let mut c = Canvas::new(PANEL_W, PANEL_H, COL_BG);

        c.stroke_rect(0, 0, PANEL_W, PANEL_H, COL_BORDER);
        c.fill_rect(1, 1, PANEL_W - 2, 3, COL_CRIMSON);

        c.fill_rect(1, 4, PANEL_W - 2, 26, COL_CARD);
        c.fill_rect(1, 30, PANEL_W - 2, 1, COL_BORDER);
        let (cache_pct, saved_mb, l2_hits) = crate::xuma_engine_bridge::cache_hud_summary();
        c.text(12, 13, "XUMA SETTINGS", COL_TEXT);
        c.text(
            98,
            13,
            &format!("// CACHE {:.0}% ({}MB) L2:{}", cache_pct, saved_mb, l2_hits),
            COL_CRIMSON,
        );
        let pending = self.restart_pending_count();
        if pending > 0 {
            let badge = format!("{pending} RESTART");
            let bw = (badge.len() as u32) * CHAR_W + 10;
            c.fill_rect(PANEL_W - 110 - bw, 9, bw, 15, [62, 46, 16]);
            c.stroke_rect(PANEL_W - 110 - bw, 9, bw, 15, COL_AMBER);
            c.text(PANEL_W - 105 - bw, 13, &badge, COL_AMBER);
        } else {
            let badge = "LIVE SYNC";
            let bw = (badge.len() as u32) * CHAR_W + 10;
            c.fill_rect(PANEL_W - 110 - bw, 9, bw, 15, [16, 48, 28]);
            c.stroke_rect(PANEL_W - 110 - bw, 9, bw, 15, COL_GREEN);
            c.text(PANEL_W - 105 - bw, 13, badge, COL_GREEN);
        }
        c.text_right(PANEL_W - 12, 13, "F1 / INS / ESC", COL_MUTED);

        let snap = crate::xuma_bridge::overlay_snapshot();
        let sys = crate::cores::system_telemetry();

        // 1. Live CPU & Auto-Adapt card (y = 36..102).
        c.fill_rect(LEFT_X, 36, LEFT_W, 66, COL_CARD);
        c.stroke_rect(LEFT_X, 36, LEFT_W, 66, COL_BORDER);
        c.fill_rect(LEFT_X, 36, 3, 66, COL_CRIMSON);
        c.text(LEFT_X + 8, 41, "CPU & AUTO-ADAPT", COL_CRIMSON);
        let topo = if sys.fast_threads > 0 && sys.fast_threads < sys.total_threads {
            format!("{}P+{}E {}T", sys.fast_threads, sys.total_threads - sys.fast_threads, sys.total_threads)
        } else {
            format!("{} THREADS", sys.total_threads)
        };
        c.text_right(LEFT_X + LEFT_W - 8, 41, &topo, COL_GREEN);
        c.text_clipped(LEFT_X + 8, 52, 33, sys.cpu_name, COL_TEXT);

        let bar_x = LEFT_X + 8;
        let bar_w = LEFT_W - 16;
        let cpu_col = if sys.sys_cpu_pct >= 85 { COL_RED } else if sys.sys_cpu_pct >= 65 { COL_AMBER } else { COL_GREEN };
        c.fill_rect(bar_x, 64, bar_w, 9, COL_BAR_BG);
        let cpu_fill = (sys.sys_cpu_pct.min(100) * bar_w) / 100;
        let proc_fill = (sys.proc_cpu_pct.min(sys.sys_cpu_pct).min(100) * bar_w) / 100;
        c.fill_rect(bar_x, 64, cpu_fill, 9, cpu_col);
        if proc_fill > 0 {
            c.fill_rect(bar_x, 64, proc_fill, 9, [78, 178, 245]);
        }
        for seg in 1..4 {
            c.fill_rect(bar_x + (bar_w * seg) / 4, 64, 1, 9, COL_BG);
        }
        c.stroke_rect(bar_x, 64, bar_w, 9, COL_BORDER);
        c.text(LEFT_X + 8, 77, &format!("SYS {:>2}%  GAME {:>2}%", sys.sys_cpu_pct, sys.proc_cpu_pct), COL_TEXT);
        c.text_right(LEFT_X + LEFT_W - 8, 77, &format!("{}:{}MS", sys.profile_tag, sys.adaptive_ms), COL_GREEN);
        c.text(LEFT_X + 8, 89, &format!("IN: {}", crate::active_input_label()), COL_TEXT);
        c.text_right(LEFT_X + LEFT_W - 8, 89, &format!("LAND:{}W", crate::cores::recommended_land_threads()), COL_MUTED);

        // 2. Live System & Game RAM card (y = 106..156).
        c.fill_rect(LEFT_X, 106, LEFT_W, 50, COL_CARD);
        c.stroke_rect(LEFT_X, 106, LEFT_W, 50, COL_BORDER);
        let ram_col = if sys.ram_pct >= 88 { COL_RED } else if sys.ram_pct >= 74 { COL_AMBER } else { COL_GREEN };
        c.text(LEFT_X + 8, 111, "SYSTEM RAM", COL_MUTED);
        c.text_right(
            LEFT_X + LEFT_W - 8,
            111,
            &format!("{:.1}/{:.0}G ({}%)", sys.ram_used_mb as f64 / 1024.0, sys.ram_total_mb as f64 / 1024.0, sys.ram_pct),
            ram_col,
        );
        c.fill_rect(bar_x, 123, bar_w, 9, COL_BAR_BG);
        let ram_fill = (sys.ram_pct.min(100) * bar_w) / 100;
        c.fill_rect(bar_x, 123, ram_fill, 9, ram_col);
        for seg in 1..4 {
            c.fill_rect(bar_x + (bar_w * seg) / 4, 123, 1, 9, COL_BG);
        }
        c.stroke_rect(bar_x, 123, bar_w, 9, COL_BORDER);
        let short_cp = match snap.commit_pressure_name {
            "Normal" => "NORM",
            "Elevated" => "ELEV",
            "High" => "HIGH",
            _ => "CRIT",
        };
        let inp_mb = crate::inplace::in_place_mb();
        let game_ram_str = if inp_mb > 0 {
            format!("G:{:.1}G INP:{inp_mb}M", sys.proc_ws_mb as f64 / 1024.0)
        } else {
            format!("GAME {:.1}G", sys.proc_ws_mb as f64 / 1024.0)
        };
        c.text(LEFT_X + 8, 136, &game_ram_str, COL_TEXT);
        let commit_mb = if snap.active && snap.proc_commit_mb > 0 { snap.proc_commit_mb } else { sys.proc_commit_mb };
        c.text_right(LEFT_X + LEFT_W - 8, 136, &format!("CMT {:.1}G [{short_cp}]", commit_mb as f64 / 1024.0), COL_MUTED);

        // 3. Live VRAM & XUMA Stage 8 card (y = 160..226).
        c.fill_rect(LEFT_X, 160, LEFT_W, 66, COL_CARD);
        c.stroke_rect(LEFT_X, 160, LEFT_W, 66, COL_BORDER);
        let (used_mb, budget_mb, shared_mb) = if snap.active && snap.vram_budget_mb > 0 {
            (snap.vram_used_mb, snap.vram_budget_mb, snap.shared_used_mb)
        } else if let Some([budget, used, _, s_used]) = video_memory {
            (used >> 20, budget >> 20, s_used >> 20)
        } else {
            (0, 0, 0)
        };
        let pct = if budget_mb > 0 { ((used_mb * 100) / budget_mb).min(150) } else { 0 };
        let (p_col, p_label) = match snap.vram_pressure {
            0 => (COL_GREEN, snap.vram_pressure_name),
            1 => (COL_AMBER, snap.vram_pressure_name),
            2 => (COL_ORANGE, snap.vram_pressure_name),
            _ => (COL_RED, snap.vram_pressure_name),
        };
        c.text(LEFT_X + 8, 165, "VRAM & XUMA S8", COL_MUTED);
        c.text_right(LEFT_X + LEFT_W - 8, 165, p_label, p_col);
        let gpu = if snap.gpu_name.is_empty() { "DIRECT3D 12 GPU" } else { snap.gpu_name.as_str() };
        c.text_clipped(LEFT_X + 8, 176, 33, gpu, COL_TEXT);

        c.fill_rect(bar_x, 188, bar_w, 9, COL_BAR_BG);
        if budget_mb > 0 {
            let fill_w = ((used_mb.min(budget_mb) * u64::from(bar_w)) / budget_mb) as u32;
            c.fill_rect(bar_x, 188, fill_w, 9, p_col);
            if snap.vram_soft_mb > 0 && snap.vram_soft_mb < budget_mb {
                let tick = ((snap.vram_soft_mb * u64::from(bar_w)) / budget_mb) as u32;
                c.fill_rect(bar_x + tick, 188, 2, 9, COL_TEXT);
            }
        }
        for seg in 1..4 {
            c.fill_rect(bar_x + (bar_w * seg) / 4, 188, 1, 9, COL_BG);
        }
        c.stroke_rect(bar_x, 188, bar_w, 9, COL_BORDER);
        let (card_mb, win_mb, refused_mb, rebar) = crate::shadow::card_vram_telemetry();
        c.text(LEFT_X + 8, 201, &format!("LOC {used_mb}/{budget_mb}M {pct}%"), COL_TEXT);
        let win_tag = if rebar { format!("REBAR {win_mb}M") } else { format!("WIN {win_mb}M") };
        let win_col = if rebar && win_mb > 0 { COL_GREEN } else if win_mb > 0 { COL_AMBER } else { COL_MUTED };
        c.text_right(LEFT_X + LEFT_W - 8, 201, &win_tag, win_col);
        let admit = if snap.admit_upload { "ADMIT OK" } else { "BACKOFF" };
        let admit_col = if snap.admit_upload { COL_GREEN } else { COL_AMBER };
        let shd_line = if refused_mb > 0 {
            format!("SHD {shared_mb}M R:{refused_mb}M")
        } else {
            format!("SHD {shared_mb}M B:{card_mb}M")
        };
        c.text(LEFT_X + 8, 213, &shd_line, if refused_mb > 0 { COL_AMBER } else { COL_MUTED });
        c.text_right(LEFT_X + LEFT_W - 8, 213, admit, admit_col);

        // 4. Live FPS Sparkline + Option Details card (y = 230..338).
        c.fill_rect(LEFT_X, 230, LEFT_W, 108, COL_CARD);
        c.stroke_rect(LEFT_X, 230, LEFT_W, 108, COL_BORDER);
        c.fill_rect(LEFT_X, 230, 3, 108, COL_CRIMSON);
        let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
        let ms = f64::from(super::METER_MS_TENTHS.load(Ordering::Relaxed)) / 10.0;
        let draws = super::METER_DRAWS.load(Ordering::Relaxed);
        let fg_mult = crate::streamline::shown_per_frame();
        let fps_col = if fps >= 30.0 { COL_GREEN } else if fps >= 15.0 { COL_AMBER } else { COL_RED };
        let fps_str = if fg_mult > 1 {
            format!("FPS {fps:.1} -> FG {:.0}", fps * f64::from(fg_mult))
        } else {
            format!("FPS {fps:.1}")
        };
        c.text(LEFT_X + 8, 235, &fps_str, fps_col);
        let fg_badge = if fg_mult > 1 { format!("FG {fg_mult}X") } else { "FG OFF".to_owned() };
        c.text_right(LEFT_X + LEFT_W - 8, 235, &fg_badge, if fg_mult > 1 { COL_GREEN } else { COL_MUTED });
        c.text(LEFT_X + 8, 246, &format!("{ms:.1} MS/F   {draws} DRAWS"), COL_MUTED);

        let sp_x = LEFT_X + 8;
        let sp_y = 257;
        let sp_w = LEFT_W - 16;
        let sp_h = 22;
        c.fill_rect(sp_x, sp_y, sp_w, sp_h, COL_BAR_BG);
        c.stroke_rect(sp_x, sp_y, sp_w, sp_h, COL_BORDER);
        let ref_y = sp_y + sp_h - (sp_h * 30 / 60).clamp(2, sp_h - 2);
        c.fill_rect(sp_x + 1, ref_y, sp_w - 2, 1, [54, 54, 70]);
        let count = self.fps_history.len();
        for (i, &val) in self.fps_history.iter().enumerate() {
            let slot = 36usize.saturating_sub(count) + i;
            let bx = sp_x + 2 + (slot as u32) * 5;
            if bx + 4 >= sp_x + sp_w {
                break;
            }
            let bh = ((u32::from(val).min(60) * (sp_h - 4)) / 60).max(2);
            let col = if val >= 30 { COL_GREEN } else if val >= 15 { COL_AMBER } else { COL_RED };
            c.fill_rect(bx, sp_y + sp_h - 2 - bh, 4, bh, col);
        }

        c.fill_rect(LEFT_X + 6, 283, LEFT_W - 12, 1, COL_BORDER);
        c.text(LEFT_X + 8, 288, "DETAILS", COL_CRIMSON);
        if self.tab == Tab::Presets {
            if let Some(p) = PRESETS.get(self.row) {
                for (li, line) in p.desc.iter().enumerate() {
                    c.text_clipped(LEFT_X + 8, 299 + (li as u32) * 10, 33, line, COL_TEXT);
                }
                let hint = if self.row == 5 { "100% LIVE!" } else if self.row == 0 { "AUTO PC!" } else { "ENTER / CLICK" };
                c.text_right(LEFT_X + LEFT_W - 8, 288, hint, if self.row == 5 || self.row == 0 { COL_GREEN } else { COL_AMBER });
            }
        } else {
            let items = Self::tab_items(self.tab);
            if let Some(&idx) = items.get(self.row) {
                let it = &ITEMS[idx];
                for (li, line) in it.desc.iter().enumerate() {
                    c.text_clipped(LEFT_X + 8, 299 + (li as u32) * 10, 33, line, COL_TEXT);
                }
                let tag = if live(it) { "LIVE NOW" } else { "RESTART (R)" };
                let tcol = if live(it) { COL_GREEN } else { COL_AMBER };
                c.text_right(LEFT_X + LEFT_W - 8, 288, tag, tcol);
            }
        }

        // --- RIGHT COLUMN: CATEGORY TABS + LIST ---
        let tab_w = RIGHT_W / TABS.len() as u32;
        for (ti, &(t, name)) in TABS.iter().enumerate() {
            let tx = RIGHT_X + (ti as u32) * tab_w;
            let tw = if ti + 1 == TABS.len() { RIGHT_X + RIGHT_W - tx } else { tab_w - 2 };
            let active = t == self.tab;
            c.fill_rect(tx, TABS_Y, tw, TABS_H, if active { COL_CRIMSON_DARK } else { COL_CARD });
            c.stroke_rect(tx, TABS_Y, tw, TABS_H, if active { COL_CRIMSON } else { COL_BORDER });
            if active {
                c.fill_rect(tx, TABS_Y + TABS_H - 2, tw, 2, COL_CRIMSON);
            }
            let text_w = (name.len() as u32) * CHAR_W;
            let text_x = tx + (tw.saturating_sub(text_w)) / 2;
            c.text(text_x, TABS_Y + 6, name, if active { COL_TEXT } else { COL_MUTED });
        }

        let list_h = 338 - LIST_Y;
        c.fill_rect(RIGHT_X, LIST_Y, RIGHT_W, list_h, COL_CARD);
        c.stroke_rect(RIGHT_X, LIST_Y, RIGHT_W, list_h, COL_BORDER);

        if self.tab == Tab::Presets {
            let active_preset = self.matching_preset();
            let rec = Self::analyze_hardware(video_memory);
            for (i, p) in PRESETS.iter().enumerate() {
                let ry = LIST_Y + 4 + (i as u32) * 28;
                let focused = i == self.row;
                let is_active = active_preset == Some(i);
                let is_rec = i == rec.preset_idx;
                c.fill_rect(RIGHT_X + 4, ry, RIGHT_W - 8, 25, if focused { COL_CRIMSON_DARK } else { COL_CARD_ALT });
                let border = if focused {
                    COL_CRIMSON
                } else if is_active {
                    COL_GREEN
                } else if is_rec {
                    COL_AMBER
                } else {
                    COL_BORDER
                };
                c.stroke_rect(RIGHT_X + 4, ry, RIGHT_W - 8, 25, border);
                if focused {
                    c.fill_rect(RIGHT_X + 4, ry, 3, 25, COL_CRIMSON);
                } else if is_active {
                    c.fill_rect(RIGHT_X + 4, ry, 3, 25, COL_GREEN);
                } else if is_rec {
                    c.fill_rect(RIGHT_X + 4, ry, 3, 25, COL_AMBER);
                }
                c.text_clipped(RIGHT_X + 12, ry + 4, 42, p.name, if focused { COL_TEXT } else { [214, 214, 226] });
                c.text_clipped(RIGHT_X + 12, ry + 14, 48, p.desc[0], COL_MUTED);
                let badge = if is_active {
                    "ATIVO"
                } else if is_rec {
                    "RECOMEND."
                } else {
                    p.badge
                };
                let bw = (badge.len() as u32) * CHAR_W + 8;
                let bx = RIGHT_X + RIGHT_W - 10 - bw;
                let badge_bg = if is_active || i == 5 {
                    [22, 92, 48]
                } else if is_rec || i == 0 {
                    [92, 66, 18]
                } else if focused {
                    COL_CRIMSON
                } else {
                    COL_BTN_BG
                };
                c.fill_rect(bx, ry + 5, bw, 12, badge_bg);
                c.text(bx + 4, ry + 8, badge, COL_TEXT);
            }
            // Hardware Analyzer + Active Profile + Custom + Controller summary box.
            let box_y = LIST_Y + 174;
            c.fill_rect(RIGHT_X + 6, box_y, RIGHT_W - 12, 86, COL_CARD_ALT);
            c.stroke_rect(RIGHT_X + 6, box_y, RIGHT_W - 12, 86, COL_BORDER);
            c.fill_rect(RIGHT_X + 6, box_y, 3, 86, COL_AMBER);
            c.text(
                RIGHT_X + 14,
                box_y + 6,
                &format!("SEU PC: ~{}GB VRAM | {}GB RAM | {}T | {}", rec.est_vram_gb, rec.ram_gb, rec.threads, rec.fg_tag),
                [120, 200, 255],
            );
            c.text_clipped(
                RIGHT_X + 14,
                box_y + 19,
                56,
                &format!("RECOMENDADO: {} ({})", rec.short_name, rec.reason),
                COL_AMBER,
            );
            c.text(RIGHT_X + 14, box_y + 33, "PERFIL ATUAL:", COL_GREEN);
            c.text_clipped(RIGHT_X + 98, box_y + 33, 42, &self.active_profile_summary(), COL_TEXT);
            let hud_layout = match self.val_of("VICTORY_PROMPTS") {
                "keys" => "TECLADO+MOUSE",
                "xbox" | "gamepad" => "XBOX",
                "playstation" => "PLAYSTATION",
                "nintendo" => "NINTENDO",
                "generic" => "GENERICO",
                _ => "AUTO",
            };
            c.text_clipped(
                RIGHT_X + 14,
                box_y + 47,
                56,
                &format!("CONTROLE: {}  |  HUD: {}", crate::active_input_label(), hud_layout),
                COL_TEXT,
            );
            c.text(RIGHT_X + 14, box_y + 61, "ABAS VIDEO/XUMA/GFX = PERFIL CUSTOM SALVO AUTOMATIC.", COL_MUTED);
            c.text(RIGHT_X + 14, box_y + 73, "[T] TRIM VRAM | [P] PRELOAD (~10GB) | [R] RESTART", COL_GREEN);
        } else {
            let items = Self::tab_items(self.tab);
            let total = items.len();
            let end = (self.scroll + VISIBLE_ROWS).min(total);
            for (vis_i, row_idx) in (self.scroll..end).enumerate() {
                let item_idx = items[row_idx];
                let item = &ITEMS[item_idx];
                let ry = LIST_Y + 4 + (vis_i as u32) * ROW_H;
                let focused = row_idx == self.row;
                let modified = self.values[item_idx] != self.started[item_idx];
                let is_live = live(item);
                let bg = if focused { COL_CRIMSON_DARK } else if vis_i % 2 == 0 { COL_CARD_ALT } else { COL_CARD };
                c.fill_rect(RIGHT_X + 4, ry, RIGHT_W - 12, ROW_H - 2, bg);
                if focused {
                    c.fill_rect(RIGHT_X + 4, ry, 3, ROW_H - 2, COL_CRIMSON);
                    c.stroke_rect(RIGHT_X + 4, ry, RIGHT_W - 12, ROW_H - 2, COL_CRIMSON);
                }
                let label_col = if focused { COL_TEXT } else { [212, 214, 226] };
                c.text_clipped(RIGHT_X + 13, ry + 7, 27, item.label, label_col);

                let shown = shown_value(item, &self.values[item_idx]);
                let val_str = format!("< {shown} >");
                let val_col = if modified && !is_live { COL_AMBER } else if is_live { COL_GREEN } else if focused { COL_TEXT } else { [196, 198, 212] };
                let right_edge = RIGHT_X + RIGHT_W - 14;
                if is_live {
                    c.text_right(right_edge, ry + 7, "LIVE", COL_GREEN);
                    c.text_right(right_edge - 30, ry + 7, &val_str, val_col);
                } else if modified {
                    c.text_right(right_edge, ry + 7, "*", COL_AMBER);
                    c.text_right(right_edge - 10, ry + 7, &val_str, val_col);
                } else {
                    c.text_right(right_edge, ry + 7, &val_str, val_col);
                }
            }
            if total > VISIBLE_ROWS {
                let sb_x = RIGHT_X + RIGHT_W - 6;
                let sb_h = list_h - 8;
                c.fill_rect(sb_x, LIST_Y + 4, 3, sb_h, COL_BAR_BG);
                let thumb_h = ((VISIBLE_ROWS as u32 * sb_h) / total as u32).max(16);
                let thumb_y = LIST_Y + 4 + ((self.scroll as u32 * (sb_h - thumb_h)) / (total - VISIBLE_ROWS) as u32);
                c.fill_rect(sb_x, thumb_y, 3, thumb_h, COL_CRIMSON);
            }
        }

        if !self.note.is_empty() {
            let toast_y = 324;
            let t_bg = if self.confirm_preload { [68, 24, 24] } else { [22, 34, 28] };
            let t_border = if self.confirm_preload { COL_RED } else { COL_GREEN };
            c.fill_rect(RIGHT_X + 6, toast_y, RIGHT_W - 12, 13, t_bg);
            c.stroke_rect(RIGHT_X + 6, toast_y, RIGHT_W - 12, 13, t_border);
            c.text_clipped(RIGHT_X + 12, toast_y + 3, 58, &self.note, COL_TEXT);
        }

        const BTNS: [(&str, u8); 6] = [
            ("[T] TRIM", 1),
            ("[R] RESTART", 2),
            ("[X] SAVE+QUIT", 0),
            ("[P] PRELOAD", 0),
            ("[BKSP] RESET", 0),
            ("[ESC] CLOSE", 0),
        ];
        let total_w = PANEL_W - 2 * LEFT_X;
        let gap = 5u32;
        let btn_w = (total_w - gap * 5) / 6;
        for (bi, &(label, style)) in BTNS.iter().enumerate() {
            let bx = LEFT_X + (bi as u32) * (btn_w + gap);
            let bw = if bi == 5 { PANEL_W - LEFT_X - bx } else { btn_w };
            let bg = match style {
                2 => COL_CRIMSON,
                1 => [22, 74, 44],
                _ if bi == 3 && self.confirm_preload => COL_ORANGE,
                _ => COL_BTN_BG,
            };
            let border = if style == 2 { COL_TEXT } else if style == 1 { COL_GREEN } else { COL_BORDER };
            c.fill_rect(bx, FOOTER_Y, bw, FOOTER_H, bg);
            c.stroke_rect(bx, FOOTER_Y, bw, FOOTER_H, border);
            let tw = (label.len() as u32) * CHAR_W;
            let tx = bx + bw.saturating_sub(tw) / 2;
            c.text(tx, FOOTER_Y + 8, label, COL_TEXT);
        }

        c
    }

    fn render_hud_pill(&self, line: &str) -> (Canvas, u32, u32) {
        let pill_w = ((line.len() as u32) * CHAR_W + 18).min(PANEL_W);
        let pill_h = 19u32;
        let mut c = Canvas::new(PANEL_W, PANEL_H, COL_BG);
        c.fill_rect(0, 0, pill_w, pill_h, COL_CARD);
        c.stroke_rect(0, 0, pill_w, pill_h, COL_BORDER);
        c.fill_rect(0, 0, 3, pill_h, COL_CRIMSON);
        c.text(9, 6, line, COL_TEXT);
        (c, pill_w, pill_h)
    }

    pub(super) fn draw(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        if self.failed {
            return;
        }
        let open = Self::open();
        let line = if open { None } else { fps_line() };
        if !open && line.is_none() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();

        let scale = (height / 540).clamp(1, 3);
        self.last_back_size = (width, height);
        self.last_scale = scale;

        if self.buffers.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, scale);
            self.failed = self.buffers.is_none();
            self.changed = true;
        }

        if open {
            if self.painted_hud.is_some() || self.last_live_refresh.elapsed() >= Duration::from_millis(500) {
                self.painted_hud = None;
                self.last_live_refresh = Instant::now();
                self.changed = true;
            }
        } else if self.painted_hud != line {
            self.painted_hud = line.clone();
            self.changed = true;
        }

        let (logical_w, logical_h) = if let Some(ref l) = line {
            (((l.len() as u32) * CHAR_W + 18).min(PANEL_W), 19)
        } else {
            (PANEL_W, PANEL_H)
        };

        let video_memory = if open && self.changed { host.video_memory() } else { None };
        let new_canvas = if self.changed {
            self.changed = false;
            Some(if let Some(ref l) = line {
                let (canvas, _, _) = self.render_hud_pill(l);
                canvas
            } else {
                self.render_full_menu(video_memory)
            })
        } else {
            None
        };
        let Some(buffers) = &mut self.buffers else { return };
        if let Some(canvas) = new_canvas {
            buffers.write_canvas(&canvas);
        }

        let w = (logical_w * scale).min(width);
        let h = (logical_h * scale).min(height);
        let (x, y) = if line.is_some() { (8.min(width.saturating_sub(w)), 8.min(height.saturating_sub(h))) } else { ((width - w) / 2, (height - h) / 2) };
        let list = &list.list;
        // SAFETY: open command list and valid committed buffers within bounds.
        unsafe {
            if std::mem::take(&mut buffers.fresh) {
                if std::mem::replace(&mut buffers.used, true) {
                    list.ResourceBarrier(&[transition(&buffers.card, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
                }
                list.CopyResource(&buffers.card, &buffers.uploads[buffers.turn].0);
                list.ResourceBarrier(&[transition(&buffers.card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: PANEL_W * scale,
                            Height: PANEL_H * scale,
                            Depth: 1,
                            RowPitch: buffers.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
            list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
        }
    }
}
