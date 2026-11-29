//! Semantic multi-depth color & style tokens for the Obsidian Terminal UI.
//!
//! Includes 5 curated truecolor palettes:
//! - `Obsidian Dark` (default: iconic `#a78bfa` / `#7c3aed` purple accent on `#131318` deep obsidian)
//! - `Catppuccin Mocha`
//! - `Tokyo Night`
//! - `Nord`
//! - `Warm Paper`
//!
//! Plus `ANSI 256`, `ANSI 16`, and `NO_COLOR`.

use std::{ops::Deref, path::Path};

use bitefoundry_theme::{
    BrandAccent, NamedThemeResolution, SemanticStyles, TerminalColorTier, ThemeTokens,
};
use ratatui::style::{Color, Style};

use crate::{config::ThemePreset, models::CalloutKind};

/// Native Obsidian Violet brand DNA overlay (`#7C3AED` light / `#A78BFA` dark).
///
/// Overlaid onto neutral transparent-canvas presets (`editorial-light`, `editorial-dark`,
/// `default`) while preserving full curated palettes (`obsidian-dark`, `catppuccin`,
/// `tokyo-night`, `nord`, `warm-paper`, etc.) verbatim.
pub const OBSIDIAN_BRAND: BrandAccent = BrandAccent {
    primary_light: Color::Rgb(124, 58, 237),
    primary_dark: Color::Rgb(167, 139, 250),
    secondary_light: Color::Rgb(109, 40, 217),
    secondary_dark: Color::Rgb(196, 181, 253),
    tertiary_light: Color::Rgb(147, 51, 234),
    tertiary_dark: Color::Rgb(216, 180, 254),
    pill_fg_light: Color::Rgb(109, 40, 217),
    pill_bg_light: Color::Rgb(237, 233, 254),
    pill_fg_dark: Color::Rgb(196, 181, 253),
    pill_bg_dark: Color::Rgb(49, 38, 84),
    pill_hover_fg_light: Color::Rgb(255, 255, 255),
    pill_hover_bg_light: Color::Rgb(124, 58, 237),
    pill_hover_fg_dark: Color::Rgb(19, 19, 24),
    pill_hover_bg_dark: Color::Rgb(167, 139, 250),
    selected_fg_light: Color::Rgb(91, 33, 182),
    selected_bg_light: Color::Rgb(237, 233, 254),
    selected_fg_dark: Color::Rgb(234, 234, 242),
    selected_bg_dark: Color::Rgb(42, 36, 66),
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub styles: SemanticStyles,
    // Shared aliases kept for existing UI and test call sites
    pub fg: Color,
    pub muted: Color,
}

impl Deref for Theme {
    type Target = SemanticStyles;

    fn deref(&self) -> &Self::Target {
        &self.styles
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::obsidian_dark()
    }
}

impl Theme {
    /// Builds an Obsidian `Theme` from shared `bitefoundry_theme::ThemeTokens` with
    /// [`OBSIDIAN_BRAND`] DNA attached.
    pub fn from_tokens(t: &ThemeTokens) -> Self {
        let styles = SemanticStyles::with_brand_accent(t.clone(), OBSIDIAN_BRAND);
        let fg = styles.fg_primary;
        let muted = styles.fg_muted;
        Self { styles, fg, muted }
    }

    /// Exports this `Theme` back to `bitefoundry_theme::ThemeTokens` so shared widgets
    /// (such as `draw_theme_picker`) render with the exact active colors.
    pub fn to_tokens(&self) -> ThemeTokens {
        self.styles.tokens().clone()
    }

    /// Resolves the active theme with precedence:
    /// `NO_COLOR` -> `cli_override` (`--theme`) -> `theme_name` (catalog/user `.toml`) -> `Theme::detect(preset)`.
    pub fn resolve_theme(
        preset: ThemePreset,
        theme_name: Option<&str>,
        cli_override: Option<&str>,
        config_dir: &Path,
    ) -> Self {
        match bitefoundry_theme::resolve_named_theme(cli_override, theme_name, config_dir) {
            NamedThemeResolution::NoColor => Self::no_color(),
            NamedThemeResolution::Auto => Self::detect(ThemePreset::Auto),
            NamedThemeResolution::Resolved(tokens) => Self::from_tokens(&tokens),
            NamedThemeResolution::Unresolved => Self::detect(preset),
        }
    }

    pub fn detect(preset: ThemePreset) -> Self {
        if preset == ThemePreset::NoColor || bitefoundry_theme::is_no_color_env() {
            return Self::no_color();
        }
        match preset {
            ThemePreset::ObsidianDark => Self::obsidian_dark(),
            ThemePreset::Catppuccin => Self::catppuccin(),
            ThemePreset::TokyoNight => Self::tokyo_night(),
            ThemePreset::Nord => Self::nord(),
            ThemePreset::WarmPaper => Self::warm_paper(),
            ThemePreset::Ansi256 => Self::ansi256(),
            ThemePreset::Ansi16 => Self::ansi16(),
            ThemePreset::NoColor => Self::no_color(),
            ThemePreset::Auto => match bitefoundry_theme::detect_terminal_tier() {
                TerminalColorTier::TrueColor => Self::obsidian_dark(),
                TerminalColorTier::Ansi256 => Self::ansi256(),
                TerminalColorTier::Ansi16 => Self::ansi16(),
                TerminalColorTier::NoColor => Self::no_color(),
            },
        }
    }

    /// Signature Obsidian Dark palette: `#a78bfa` / `#7c3aed` purple accent on `#131318` deep obsidian.
    pub fn obsidian_dark() -> Self {
        Self::from_tokens(&bitefoundry_theme::obsidian_dark())
    }

    /// Catppuccin Mocha palette with Mauve `#cba6f7` accent.
    pub fn catppuccin() -> Self {
        Self::from_tokens(&bitefoundry_theme::catppuccin_mocha())
    }

    pub fn tokyo_night() -> Self {
        let mut t = bitefoundry_theme::tokyo_night();
        std::mem::swap(&mut t.accent, &mut t.accent_deep);
        t.border_focus = t.accent;
        Self::from_tokens(&t)
    }

    pub fn nord() -> Self {
        let mut t = bitefoundry_theme::nord();
        t.accent = Color::Rgb(180, 142, 173);
        t.accent_deep = Color::Rgb(136, 192, 208);
        t.border_focus = t.accent;
        Self::from_tokens(&t)
    }

    pub fn warm_paper() -> Self {
        Self::from_tokens(&bitefoundry_theme::warm_paper())
    }

    pub fn ansi256() -> Self {
        let mut t = bitefoundry_theme::ansi256();
        t.accent = Color::Indexed(141);
        t.accent_deep = Color::Indexed(98);
        t.accent_soft = Color::Indexed(183);
        t.bg_composer = Color::Indexed(235);
        t.code_fg = Color::Indexed(209);
        t.tag_fg = Color::Indexed(183);
        t.border_focus = t.accent;
        Self::from_tokens(&t)
    }

    pub fn ansi16() -> Self {
        let mut t = bitefoundry_theme::ansi16();
        t.accent = Color::Magenta;
        t.accent_deep = Color::Magenta;
        t.accent_soft = Color::LightMagenta;
        t.info = Color::Cyan;
        t.border_focus = Color::Magenta;
        Self::from_tokens(&t)
    }

    pub fn no_color() -> Self {
        Self::from_tokens(&bitefoundry_theme::no_color())
    }

    pub fn callout_color(&self, kind: CalloutKind) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        match kind {
            CalloutKind::Note | CalloutKind::Example => self.accent,
            CalloutKind::Tip | CalloutKind::Success => self.success,
            CalloutKind::Info | CalloutKind::Question => self.info,
            CalloutKind::Warning => self.warning,
            CalloutKind::Danger => self.error,
            CalloutKind::Quote => self.fg_muted,
        }
    }

    pub fn wikilink_style(&self, resolved: bool) -> Style {
        self.styles.link_style(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn all_5_curated_obsidian_palettes_render() {
        for preset in [
            ThemePreset::ObsidianDark,
            ThemePreset::Catppuccin,
            ThemePreset::TokyoNight,
            ThemePreset::Nord,
            ThemePreset::WarmPaper,
            ThemePreset::Ansi256,
            ThemePreset::Ansi16,
            ThemePreset::NoColor,
        ] {
            let t = Theme::detect(preset);
            let _ = t.callout_color(CalloutKind::Tip);
            let _ = t.tag_pill_style();
            let _ = t.wikilink_style(true);
            let _ = t.wikilink_style(false);
        }
    }

    #[test]
    fn from_tokens_and_to_tokens_preserve_all_palette_fields() {
        let tokens = bitefoundry_theme::catppuccin_mocha();
        let theme = Theme::from_tokens(&tokens);
        assert_eq!(theme.is_light, tokens.is_light);
        assert_eq!(theme.no_color, tokens.no_color);
        assert_eq!(theme.ansi16_only, tokens.ansi16_only);
        assert_eq!(theme.bg_canvas, tokens.bg_canvas);
        assert_eq!(theme.bg_sidebar, tokens.bg_sidebar);
        assert_eq!(theme.fg_primary, tokens.fg_primary);
        assert_eq!(theme.fg, tokens.fg_primary);
        assert_eq!(theme.muted, tokens.fg_muted);
        assert_eq!(theme.accent, tokens.accent);
        assert_eq!(theme.accent_deep, tokens.accent_deep);
        assert_eq!(theme.tag_fg, tokens.tag_fg);
        assert_eq!(theme.tag_bg, tokens.tag_bg);

        let exported = theme.to_tokens();
        assert_eq!(exported.bg_canvas, tokens.bg_canvas);
        assert_eq!(exported.bg_elevated, tokens.bg_elevated);
        assert_eq!(exported.fg_primary, tokens.fg_primary);
        assert_eq!(exported.accent, tokens.accent);
        assert_eq!(exported.border_focus, tokens.border_focus);
        assert_eq!(Theme::from_tokens(&exported), theme);
    }

    #[tokio::test]
    async fn resolve_theme_handles_builtin_default_user_toml_cli_and_no_color() {
        let _lock = TEST_ENV_LOCK.lock().await;
        let _guard = EnvVarGuard::set(&[("NO_COLOR", None)]);

        let dir = tempfile::tempdir().unwrap();
        let themes_dir = dir.path().join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("solar-custom.toml"),
            "name = \"Solar Custom\"\nbase = \"nord\"\naccent = \"#ff6600\"\n",
        )
        .unwrap();

        // Built-in catppuccin-mocha via theme_name
        let cat = Theme::resolve_theme(
            ThemePreset::ObsidianDark,
            Some("catppuccin-mocha"),
            None,
            dir.path(),
        );
        assert_eq!(
            cat,
            Theme::from_tokens(&bitefoundry_theme::catppuccin_mocha())
        );

        // Terminal inherit "default" leaves surfaces and primary fg as Color::Reset
        let term_default =
            Theme::resolve_theme(ThemePreset::ObsidianDark, Some("default"), None, dir.path());
        assert!(!term_default.no_color);
        assert_eq!(term_default.bg_canvas, Color::Reset);
        assert_eq!(term_default.bg_sidebar, Color::Reset);
        assert_eq!(term_default.fg_primary, Color::Reset);

        // User drop-in .toml theme in <config_dir>/themes/
        let custom = Theme::resolve_theme(
            ThemePreset::ObsidianDark,
            Some("solar-custom"),
            None,
            dir.path(),
        );
        assert_eq!(custom.accent, Color::Rgb(255, 102, 0));
        assert_eq!(custom.error, bitefoundry_theme::nord().error);

        // CLI --theme override takes precedence over persisted theme_name and preset
        let cli_wins = Theme::resolve_theme(
            ThemePreset::WarmPaper,
            Some("catppuccin-mocha"),
            Some("dracula"),
            dir.path(),
        );
        assert_eq!(cli_wins, Theme::from_tokens(&bitefoundry_theme::dracula()));

        // NO_COLOR takes highest precedence over cli_override, theme_name, and preset
        let _no_color = EnvVarGuard::set(&[("NO_COLOR", Some("1"))]);
        let mono = Theme::resolve_theme(
            ThemePreset::ObsidianDark,
            Some("catppuccin-mocha"),
            Some("dracula"),
            dir.path(),
        );
        assert!(mono.no_color);
        assert_eq!(mono.accent, Color::Reset);
        assert_eq!(mono.bg_canvas, Color::Reset);
    }

    #[test]
    fn obsidian_brand_accent_overlays_editorial_presets_and_preserves_curated_themes() {
        let light = Theme::from_tokens(&bitefoundry_theme::editorial_light());
        assert_eq!(light.brand_accent(), Some(&OBSIDIAN_BRAND));
        assert_eq!(light.accent, Color::Rgb(124, 58, 237));
        assert_eq!(light.border_focus, Color::Rgb(124, 58, 237));

        let dark = Theme::from_tokens(&bitefoundry_theme::editorial_dark());
        assert_eq!(dark.brand_accent(), Some(&OBSIDIAN_BRAND));
        assert_eq!(dark.accent, Color::Rgb(167, 139, 250));
        assert_eq!(dark.border_focus, Color::Rgb(167, 139, 250));

        let obsidian = Theme::obsidian_dark();
        assert_eq!(obsidian.brand_accent(), Some(&OBSIDIAN_BRAND));
        assert_eq!(obsidian.accent, Color::Rgb(167, 139, 250));
        assert_eq!(obsidian.bg_canvas, Color::Rgb(19, 19, 24));
    }
}
