/* gui/app/theme.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The GUI's colour system: Light, Dark, and System theme resolution, adaptive
//! palettes, project badge colour derivation, and reduced-motion animations.

use gpui::{Rgba, WindowAppearance, rgb, rgba};

/// User-selected UI appearance mode stored in GUI preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThemePreference {
    System,
    Light,
    #[default]
    Dark,
}

impl ThemePreference {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub(crate) fn resolve(self, appearance: WindowAppearance) -> ResolvedTheme {
        match self {
            Self::Light => ResolvedTheme::Light,
            Self::Dark => ResolvedTheme::Dark,
            Self::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => ResolvedTheme::Light,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ResolvedTheme::Dark,
            },
        }
    }
}

/// Concrete Light/Dark theme resolved for the current frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedTheme {
    Light,
    Dark,
}

impl ResolvedTheme {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Concrete RGBA palette (`0xRRGGBBAA`) for a [`ResolvedTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Palette {
    pub(crate) window_bg: u32,
    pub(crate) panel_bg: u32,
    pub(crate) card_bg: u32,
    pub(crate) raised_bg: u32,
    pub(crate) hover_bg: u32,
    pub(crate) neutral_button_bg: u32,
    pub(crate) border_subtle: u32,
    pub(crate) window_border: u32,
    pub(crate) focus_ring: u32,
    pub(crate) muted_text: u32,
    pub(crate) hint_text: u32,
    pub(crate) row_text: u32,
    pub(crate) strong_text: u32,
    pub(crate) body_text: u32,
    pub(crate) selected_text: u32,
    pub(crate) on_action_text: u32,
    pub(crate) accent: u32,
    pub(crate) action: u32,
    pub(crate) action_faded: u32,
    pub(crate) warning: u32,
    pub(crate) danger: u32,
    pub(crate) transparent: u32,
}

impl Palette {
    pub(crate) const fn for_theme(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Dark => Self {
                window_bg: 0x1111_1bff,
                panel_bg: 0x1a1a_26ff,
                card_bg: 0x1616_22ff,
                raised_bg: 0x2626_36ff,
                hover_bg: 0x2222_32ff,
                neutral_button_bg: 0x2e2e_40ff,
                border_subtle: 0x2a2a_3acc,
                window_border: 0x3a3a_4aff,
                focus_ring: 0x7fd3_ffcc,
                muted_text: 0x7a7a_90ff,
                hint_text: 0x6a6a_80ff,
                row_text: 0x9a9a_b0ff,
                strong_text: 0xc8c8_d8ff,
                body_text: 0xe6e6_f0ff,
                selected_text: 0xffff_ffff,
                on_action_text: 0xffff_ffff,
                accent: 0x7fd3_ffff,
                action: 0x2ea0_43ff,
                action_faded: 0x2ea0_4366,
                warning: 0xd299_22ff,
                danger: 0xe06c_75ff,
                transparent: 0x0000_0000,
            },
            ResolvedTheme::Light => Self {
                window_bg: 0xf4f6_faff,
                panel_bg: 0xffff_ffff,
                card_bg: 0xffff_ffff,
                raised_bg: 0xe7eb_f3ff,
                hover_bg: 0xedf0_f7ff,
                neutral_button_bg: 0xe3e7_f0ff,
                border_subtle: 0xd8de_eaff,
                window_border: 0xc7cf_deff,
                focus_ring: 0x2563_ebcc,
                muted_text: 0x646c_7eff,
                hint_text: 0x7b83_96ff,
                row_text: 0x4b53_66ff,
                strong_text: 0x1f25_33ff,
                body_text: 0x1418_24ff,
                selected_text: 0x1115_21ff,
                on_action_text: 0xffff_ffff,
                accent: 0x1d6f_ebff,
                action: 0x2ea0_43ff,
                action_faded: 0x2ea0_4328,
                warning: 0xb453_09ff,
                danger: 0xcf22_2eff,
                transparent: 0x0000_0000,
            },
        }
    }
}

/// Adaptive colours for a colored project pill and weekly progress bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProjectBadgeStyle {
    pub(crate) dot: Rgba,
    pub(crate) bg: Rgba,
    pub(crate) border: Rgba,
    pub(crate) text: Rgba,
    pub(crate) bar: Rgba,
}

fn blend_channel(a: u8, b: u8, weight_b_pct: u32) -> u8 {
    let wa = 100 - weight_b_pct;
    ((u32::from(a) * wa + u32::from(b) * weight_b_pct) / 100) as u8
}

fn mix_rgb(base: u32, target: u32, weight_target_pct: u32) -> u32 {
    let r = blend_channel(
        ((base >> 16) & 0xff) as u8,
        ((target >> 16) & 0xff) as u8,
        weight_target_pct,
    );
    let g = blend_channel(
        ((base >> 8) & 0xff) as u8,
        ((target >> 8) & 0xff) as u8,
        weight_target_pct,
    );
    let b = blend_channel(
        (base & 0xff) as u8,
        (target & 0xff) as u8,
        weight_target_pct,
    );
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Derive tinted pill background, border, legible label text, dot, and bar
/// colours for a project's optional `0xRRGGBB` colour under `theme`.
pub(crate) fn project_badge_style(
    colour: Option<u32>,
    theme: ResolvedTheme,
    palette: &Palette,
) -> ProjectBadgeStyle {
    match colour {
        Some(c) => {
            let clean = c & 0x00ff_ffff;
            let (bg_alpha, border_alpha, text_rgb) = match theme {
                ResolvedTheme::Dark => (0x26, 0x5c, mix_rgb(clean, 0x00ff_ffff, 45)),
                ResolvedTheme::Light => (0x1c, 0x48, mix_rgb(clean, 0x0014_1824, 48)),
            };
            ProjectBadgeStyle {
                dot: rgb(clean),
                bg: rgba((clean << 8) | bg_alpha),
                border: rgba((clean << 8) | border_alpha),
                text: rgb(text_rgb),
                bar: rgb(clean),
            }
        }
        None => ProjectBadgeStyle {
            dot: rgba(palette.muted_text),
            bg: rgba(palette.raised_bg),
            border: rgba(palette.border_subtle),
            text: rgba(palette.strong_text),
            bar: rgba(palette.accent),
        },
    }
}

/// Whether decorative motion (fades, pulses) may run, from the
/// `TIMETRACK_REDUCED_MOTION` environment variable.
pub(super) fn motion_enabled() -> bool {
    motion_enabled_from(std::env::var("TIMETRACK_REDUCED_MOTION").ok().as_deref())
}

/// `motion_enabled` over an already-read value, so the rule is
/// unit-testable without mutating the process environment.
pub(super) fn motion_enabled_from(value: Option<&str>) -> bool {
    value != Some("1")
}

/// The week total's opacity at `delta` (0..=1) of its change pulse:
/// starts at 0.35 and lands at exactly 1.0. Out-of-range deltas from a
/// misbehaving easing are clamped so the hero stays renderable.
pub(super) fn hero_opacity(delta: f32) -> f32 {
    0.35 + 0.65 * delta.clamp(0.0, 1.0)
}

/// How long the week total's change pulse runs.
pub(super) const HERO_PULSE_MS: u64 = 200;

/// How long a prompt panel takes to fade in when it mounts.
pub(super) const PROMPT_FADE_MS: u64 = 150;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_motion_env_only_the_literal_1_disables_motion() {
        assert!(motion_enabled_from(None));
        assert!(motion_enabled_from(Some("")));
        assert!(motion_enabled_from(Some("0")));
        assert!(motion_enabled_from(Some("yes")));
        assert!(!motion_enabled_from(Some("1")));
    }

    #[test]
    fn hero_pulse_starts_dim_and_lands_fully_opaque() {
        assert_eq!(hero_opacity(0.0), 0.35);
        assert_eq!(hero_opacity(1.0), 1.0);
        assert!(hero_opacity(0.5) > hero_opacity(0.0));
        assert!(hero_opacity(0.5) < hero_opacity(1.0));
        assert_eq!(hero_opacity(-1.0), 0.35);
        assert_eq!(hero_opacity(2.0), 1.0);
    }

    #[test]
    fn theme_preference_parses_and_resolves_system_appearance() {
        assert_eq!(ThemePreference::default(), ThemePreference::Dark);
        for pref in [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ] {
            assert_eq!(ThemePreference::parse(pref.as_str()), Some(pref));
            assert!(!pref.label().is_empty());
        }
        assert_eq!(ResolvedTheme::Light.as_str(), "Light");
        assert_eq!(ResolvedTheme::Dark.as_str(), "Dark");
        assert_eq!(ThemePreference::parse("DARK"), Some(ThemePreference::Dark));
        assert_eq!(ThemePreference::parse("bogus"), None);

        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::Light),
            ResolvedTheme::Light
        );
        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::VibrantLight),
            ResolvedTheme::Light
        );
        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::Dark),
            ResolvedTheme::Dark
        );
        assert_eq!(
            ThemePreference::System.resolve(WindowAppearance::VibrantDark),
            ResolvedTheme::Dark
        );
        assert_eq!(
            ThemePreference::Light.resolve(WindowAppearance::Dark),
            ResolvedTheme::Light
        );
        assert_eq!(
            ThemePreference::Dark.resolve(WindowAppearance::Light),
            ResolvedTheme::Dark
        );
    }

    #[test]
    fn project_badge_style_adapts_contrast_for_light_and_dark() {
        let dark_p = Palette::for_theme(ResolvedTheme::Dark);
        let light_p = Palette::for_theme(ResolvedTheme::Light);

        let dark_colored = project_badge_style(Some(0x3b9eff), ResolvedTheme::Dark, &dark_p);
        let light_colored = project_badge_style(Some(0x3b9eff), ResolvedTheme::Light, &light_p);
        assert_eq!(dark_colored.dot, rgb(0x3b9eff));
        assert_eq!(dark_colored.bar, rgb(0x3b9eff));
        // Dark theme mixes badge text lighter; light theme mixes badge text darker.
        assert!(dark_colored.text.r > light_colored.text.r);

        let uncolored = project_badge_style(None, ResolvedTheme::Dark, &dark_p);
        assert_eq!(uncolored.dot, rgba(dark_p.muted_text));
        assert_eq!(uncolored.bar, rgba(dark_p.accent));
    }
}
