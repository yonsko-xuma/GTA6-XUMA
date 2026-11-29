//! Optional title graphics-settings overrides (off unless explicitly set):
//! `VICTORY_LOD_SCALE`, `VICTORY_SMALL_CULL`, `VICTORY_VEHICLE_LOD_BIAS`, and
//! `VICTORY_SHADOW_MAX` (also accepts `KLBF_*` aliases).
//!
//! Ported from PastiiJay/klbf-lab (`quality.rs`, GPL-3.0; idea from ToLIManl/VIctory-Hydra).
//! Every instruction/table site is verified byte-for-byte against retail build 1.0.2.1 before
//! patching; unknown builds are left untouched without error.
//!
//! Crucially, none of these switches alter world/character texture sharpness or lighting:
//! `VICTORY_SHADOW_MAX` only caps the 4-entry shadow-map resolution table (`[1536, 1280, 2048, 4096]`),
//! and the 3 float loads adjust geometry LOD / small-prop culling distance.

/// A float load of the settings object to replace: where, what, and the bytes there (the load,
/// then the instruction after it, compared too; only the load's 8 bytes are rewritten).
pub struct Load {
    pub at: usize,
    pub what: &'static str,
    pub switch: &'static str,
    pub alias: &'static str,
    pub range: (f32, f32),
    pub bytes: &'static [u8],
}

const LOAD_LEN: usize = 8;

pub const LOADS: [Load; 3] = [
    Load {
        at: 0x224360a,
        what: "world detail distance",
        switch: "VICTORY_LOD_SCALE",
        alias: "KLBF_LOD_SCALE",
        range: (0.05, 1.0),
        // vmovss xmm0, [rsi+0xd4] ; vmovss [rip+..], xmm0
        bytes: &[0xc5, 0xfa, 0x10, 0x86, 0xd4, 0x00, 0x00, 0x00, 0xc5, 0xfa, 0x11, 0x05, 0xe6, 0xab, 0xf1, 0x07],
    },
    Load {
        at: 0x2243651,
        what: "small object cull size",
        switch: "VICTORY_SMALL_CULL",
        alias: "KLBF_SMALL_CULL",
        range: (0.25, 16.0),
        // vmovss xmm0, [rsi+0x10c] ; vmovss [rip+..], xmm0
        bytes: &[0xc5, 0xfa, 0x10, 0x86, 0x0c, 0x01, 0x00, 0x00, 0xc5, 0xfa, 0x11, 0x05, 0xeb, 0x61, 0x60, 0x04],
    },
    Load {
        at: 0x2243720,
        what: "vehicle detail bias",
        switch: "VICTORY_VEHICLE_LOD_BIAS",
        alias: "KLBF_VEHICLE_LOD_BIAS",
        range: (-2.0, 4.0),
        // vmovss xmm0, [rsi+0x184] ; call
        bytes: &[0xc5, 0xfa, 0x10, 0x86, 0x84, 0x01, 0x00, 0x00, 0xe8, 0x13, 0xbc, 0xca, 0x03],
    },
];

/// The shadow map sizes by level (`game_scarlett_master.exe` 1.0.2.1).
pub const SHADOW_TABLE: usize = 0x63deff8;
pub const SHADOW_SIZES: [u32; 4] = [1536, 1280, 2048, 4096];

/// A value inside `range`, `None` otherwise (and for anything that is not a number).
pub fn parse_value(spec: &str, (lo, hi): (f32, f32)) -> Option<f32> {
    spec.trim().parse::<f32>().ok().filter(|v| v.is_finite() && (lo..=hi).contains(v))
}

/// `VICTORY_SHADOW_MAX`: a power of two from 512 to 4096.
pub fn parse_shadow_max(spec: &str) -> Option<u32> {
    spec.trim().parse::<u32>().ok().filter(|v| v.is_power_of_two() && (512..=4096).contains(v))
}

/// The shadow-map table capped at `max`.
pub fn shadow_table(max: u32) -> [u32; 4] {
    SHADOW_SIZES.map(|s| s.min(max))
}

/// `vmovss xmm0, [rip+disp32]` for a value at `value_at`, the load being at `at`.
pub fn load_code(at: usize, value_at: usize) -> Option<[u8; LOAD_LEN]> {
    let disp = i32::try_from(value_at as i64 - (at + LOAD_LEN) as i64).ok()?.to_le_bytes();
    Some([0xc5, 0xfa, 0x10, 0x05, disp[0], disp[1], disp[2], disp[3]])
}

#[cfg(windows)]
fn asked<T>(name: &str, alias: &str, parse: impl Fn(&str) -> Option<T>, expected: &str) -> Option<T> {
    let spec = std::env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var(alias).ok().filter(|s| !s.trim().is_empty()))?;
    let v = parse(&spec);
    if v.is_none() {
        eprintln!("quality: {name}={spec}: expected {expected}; left as the title has it");
    }
    v
}

/// Applies the quality overrides that are explicitly set in the environment.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    let values: Vec<(&Load, f32)> = LOADS
        .iter()
        .filter_map(|l| {
            Some((
                l,
                asked(l.switch, l.alias, |s| parse_value(s, l.range), &format!("{} to {}", l.range.0, l.range.1))?,
            ))
        })
        .collect();
    if !values.is_empty() {
        match crate::tls::near(base, size) {
            Ok(page) => {
                for (i, (load, v)) in values.iter().enumerate() {
                    let slot = page as usize + i * 4;
                    // SAFETY: our fresh page of 4096 bytes, read-write, kept for the process.
                    unsafe { (slot as *mut f32).write(*v) };
                    let done = if load.at + load.bytes.len() > size {
                        Err("outside the image".to_owned())
                    } else if let Some(code) = load_code(base + load.at, slot) {
                        // SAFETY: the caller's promise; the bytes are compared first.
                        unsafe { crate::callhook::patch_bytes(base + load.at, load.bytes, &code) }.map_err(|e| e.to_string())
                    } else {
                        Err("our page is out of rel32 reach".to_owned())
                    };
                    report(load.what, load.switch, &format!("{v}"), load.at, done);
                }
            }
            Err(e) => tracing::warn!(
                error = %e,
                "quality: no page near the image; LOD/cull switches not applied"
            ),
        }
    }
    if let Some(max) = asked("VICTORY_SHADOW_MAX", "KLBF_SHADOW_MAX", parse_shadow_max, "512, 1024, 2048 or 4096") {
        let bytes = |t: [u32; 4]| t.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>();
        let done = if SHADOW_TABLE + 16 > size {
            Err("outside the image".to_owned())
        } else {
            // SAFETY: the caller's promise; the bytes are compared first.
            unsafe { crate::callhook::patch_bytes(base + SHADOW_TABLE, &bytes(SHADOW_SIZES), &bytes(shadow_table(max))) }
                .map_err(|e| e.to_string())
        };
        report("shadow map sizes", "VICTORY_SHADOW_MAX", &format!("{:?}", shadow_table(max)), SHADOW_TABLE, done);
    }
}

#[cfg(windows)]
fn report(what: &str, switch: &str, value: &str, at: usize, done: Result<(), String>) {
    let offset = format!("{at:#x}");
    match &done {
        Ok(()) => tracing::info!(site = %offset, what, switch, value, "quality: patched"),
        Err(why) => tracing::warn!(site = %offset, what, switch, why, "quality: not patched (another build of the title?)"),
    }
    println!(
        "quality: {what} ({switch}={value}) at title+{offset}: {}",
        if done.is_ok() { "Done" } else { "not patched" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_inside_their_range_only() {
        let lod = LOADS[0].range;
        assert_eq!(parse_value("0.3", lod), Some(0.3));
        assert_eq!(parse_value(" 1 ", lod), Some(1.0));
        assert_eq!(parse_value("0", lod), None);
        assert_eq!(parse_value("1.5", lod), None);
        assert_eq!(parse_value("nan", lod), None);
        assert_eq!(parse_value("-1", LOADS[2].range), Some(-1.0));
        assert_eq!(parse_shadow_max("1024"), Some(1024));
        assert_eq!(parse_shadow_max("1000"), None);
        assert_eq!(parse_shadow_max("256"), None);
        assert_eq!(shadow_table(1024), [1024; 4]);
        assert_eq!(shadow_table(2048), [1536, 1280, 2048, 2048]);
    }

    #[test]
    fn each_place_is_a_settings_load_of_the_replacement_length() {
        for l in &LOADS {
            assert_eq!(&l.bytes[..4], &[0xc5, 0xfa, 0x10, 0x86], "{}", l.what);
            assert!(l.bytes.len() > LOAD_LEN);
        }
    }

    #[test]
    fn the_load_reads_our_slot() {
        let at = 0x1_4000_0000usize;
        let slot = at - 0x1000;
        let c = load_code(at, slot).unwrap();
        let disp = i32::from_le_bytes(c[4..8].try_into().unwrap());
        assert_eq!((at + LOAD_LEN) as i64 + i64::from(disp), slot as i64);
        assert_eq!(load_code(at, at + (3 << 30)), None);
    }
}
