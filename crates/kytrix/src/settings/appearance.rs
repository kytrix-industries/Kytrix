use std::str::FromStr;

use audio::{
    catalog::{BUILTIN_PRESETS, preset_index, preset_index_by_str},
    types::{AudioBus, AudioPriority, SoundPresetId},
};
use config::schema::{AppConfig, AudioSettings, DataTimeZone, MarketColorScheme};
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone, IconButton, IconButtonHandle},
        feedback::{Badge, BadgeTone},
        forms::{SectionCard, SettingRow},
        select::{Select, SelectHandle, SelectOption},
        slider::{Slider, SliderHandle},
        toggle::{Switch, SwitchHandle},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{descriptor::SoundCueDescriptor, registry::WidgetRegistry};

use super::modal::{ActionQueue, SettingsAction, SettingsContext, SettingsEvent, push_action};
use crate::app::services::audio_policy_from_settings;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioVolumeChannel {
    Master,
    Alerts,
    Ui,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AppearanceAction {
    SetMarketColorScheme(MarketColorScheme),
    ToggleReduceMotion,
    SetLocale(Locale),
    SetTimeZone(i8),
    ToggleAudioMuted,
    PreviewAudioVolume {
        channel: AudioVolumeChannel,
        value: u8,
    },
    CommitAudioVolume {
        channel: AudioVolumeChannel,
        value: u8,
    },
    SetCuePreset {
        cue_id: SmolStr,
        preset_id: SmolStr,
    },
    PreviewCue {
        cue_id: SmolStr,
    },
    ResetCueDefault {
        cue_id: SmolStr,
    },
    ResetAllAudioDefaults,
}

struct TimeZonePreset {
    offset: i8,
    label_en: &'static str,
    label_zh: &'static str,
}

const TIME_ZONE_PRESETS: [TimeZonePreset; 5] = [
    TimeZonePreset {
        offset: -5,
        label_en: "UTC-5 (New York)",
        label_zh: "UTC-5 (纽约)",
    },
    TimeZonePreset {
        offset: 0,
        label_en: "UTC+0 (London)",
        label_zh: "UTC+0 (伦敦)",
    },
    TimeZonePreset {
        offset: 1,
        label_en: "UTC+1 (Frankfurt)",
        label_zh: "UTC+1 (法兰克福)",
    },
    TimeZonePreset {
        offset: 8,
        label_en: "UTC+8 (HK/SG)",
        label_zh: "UTC+8 (香港/新加坡)",
    },
    TimeZonePreset {
        offset: 9,
        label_en: "UTC+9 (Tokyo)",
        label_zh: "UTC+9 (东京)",
    },
];

pub fn format_utc_offset(hours: i8) -> SmolStr {
    if hours >= 0 {
        format_smolstr!("UTC+{hours}")
    } else {
        format_smolstr!("UTC{hours}")
    }
}

fn find_cue_descriptor(
    registry: &WidgetRegistry,
    cue_id: &str,
) -> Option<&'static SoundCueDescriptor> {
    registry.iter().find_map(|reg| {
        reg.descriptor()
            .sound_cues
            .iter()
            .find(|cue| cue.cue_id.as_str() == cue_id)
    })
}

fn set_audio_channel(audio: &mut AudioSettings, channel: AudioVolumeChannel, value: u8) {
    let clamped = value.min(100);
    match channel {
        AudioVolumeChannel::Master => audio.master_volume = clamped,
        AudioVolumeChannel::Alerts => audio.alerts_volume = clamped,
        AudioVolumeChannel::Ui => audio.ui_volume = clamped,
    }
}

fn format_volume_percent(value: f32) -> SmolStr {
    format_smolstr!("{}%", value.round().clamp(0.0, 100.0) as u8)
}

pub(super) fn apply_action(
    action: AppearanceAction,
    ctx: &SettingsContext<'_>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    match action {
        AppearanceAction::PreviewAudioVolume { channel, value } => {
            let mut preview = ctx.services.config.current().audio.clone();
            set_audio_channel(&mut preview, channel, value);
            ctx.services
                .audio
                .apply_policy(&audio_policy_from_settings(&preview));
            return Ok(());
        }
        AppearanceAction::PreviewCue { cue_id } => {
            let _ = ctx.services.audio.play_cue(cue_id.as_str());
            return Ok(());
        }
        _ => {}
    }

    let mut preview_after: Option<(SmolStr, SmolStr)> = None;
    let result = match action {
        AppearanceAction::SetMarketColorScheme(scheme) => ctx.services.config.update(|cfg| {
            cfg.market_color_scheme = scheme;
            Ok(())
        }),
        AppearanceAction::ToggleReduceMotion => ctx.services.config.update(|cfg| {
            cfg.reduce_motion = !cfg.reduce_motion;
            Ok(())
        }),
        AppearanceAction::SetLocale(locale) => {
            let saved = ctx.services.config.update(|cfg| {
                cfg.locale = locale;
                Ok(())
            });
            if saved.is_ok() {
                ctx.tr.set_locale(locale);
            }
            saved
        }
        AppearanceAction::SetTimeZone(hours) => ctx.services.config.update(|cfg| {
            cfg.data_time_zone = DataTimeZone::new(hours)?;
            Ok(())
        }),
        AppearanceAction::ToggleAudioMuted => ctx.services.config.update(|cfg| {
            cfg.audio.muted = !cfg.audio.muted;
            Ok(())
        }),
        AppearanceAction::CommitAudioVolume { channel, value } => {
            ctx.services.config.update(|cfg| {
                set_audio_channel(&mut cfg.audio, channel, value);
                Ok(())
            })
        }
        AppearanceAction::SetCuePreset { cue_id, preset_id } => {
            let desc = find_cue_descriptor(ctx.registry, cue_id.as_str());
            let is_default = desc.is_some_and(|c| c.default_preset.as_str() == preset_id.as_str());
            let saved = ctx.services.config.update(|cfg| {
                if is_default {
                    cfg.audio.cue_overrides.remove(cue_id.as_str());
                } else {
                    cfg.audio
                        .cue_overrides
                        .insert(cue_id.clone(), preset_id.clone());
                }
                Ok(())
            });
            if saved.is_ok() {
                preview_after = Some((cue_id, preset_id));
            }
            saved
        }
        AppearanceAction::ResetCueDefault { cue_id } => ctx.services.config.update(|cfg| {
            cfg.audio.cue_overrides.remove(cue_id.as_str());
            Ok(())
        }),
        AppearanceAction::ResetAllAudioDefaults => ctx.services.config.update(|cfg| {
            cfg.audio.cue_overrides.clear();
            Ok(())
        }),
        AppearanceAction::PreviewAudioVolume { .. } | AppearanceAction::PreviewCue { .. } => {
            unreachable!()
        }
    };

    match result {
        Ok(next_cfg) => {
            ctx.services
                .audio
                .apply_policy(&audio_policy_from_settings(&next_cfg.audio));
            if let Some((cue_id, preset_id)) = preview_after
                && !ctx.services.audio.play_cue(cue_id.as_str())
                && let Ok(preset) = SoundPresetId::from_str(preset_id.as_str())
            {
                let (bus, priority) = find_cue_descriptor(ctx.registry, cue_id.as_str())
                    .map_or((AudioBus::Alerts, AudioPriority::High), |d| {
                        (d.bus, d.priority)
                    });
                let _ = ctx.services.audio.play_preset(preset, bus, priority);
            }
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        Err(err) => Err(SmolStr::new(err.to_string())),
    }
}

struct CueRowHandles {
    cue_id: SmolStr,
    default_preset: SoundPresetId,
    select: SelectHandle,
    reset_btn: IconButtonHandle,
}

pub(super) struct AppearanceView {
    market: SelectHandle,
    reduce_motion: SwitchHandle,
    lang: SelectHandle,
    audio_muted: SwitchHandle,
    master_volume: SliderHandle,
    alerts_volume: SliderHandle,
    ui_volume: SliderHandle,
    reset_all_btn: ButtonHandle,
    cue_rows: Vec<CueRowHandles>,
    last_synced_audio: AudioSettings,
}

impl AppearanceView {
    pub(super) fn sync(&mut self, window: &mut Window, cfg: &AppConfig, theme: &Theme) {
        let scheme_idx = match cfg.market_color_scheme {
            MarketColorScheme::International => 0,
            MarketColorScheme::Asia => 1,
        };
        let lang_idx = match cfg.locale {
            Locale::En => 0,
            Locale::ZhCn => 1,
        };
        self.market.set_selected(window, Some(scheme_idx), theme);
        self.reduce_motion
            .set_checked(window, cfg.reduce_motion, theme);
        self.lang.set_selected(window, Some(lang_idx), theme);

        let any_dragging = self.master_volume.is_dragging()
            || self.alerts_volume.is_dragging()
            || self.ui_volume.is_dragging();
        if cfg.audio != self.last_synced_audio || any_dragging {
            self.audio_muted.set_checked(window, cfg.audio.muted, theme);
            self.master_volume
                .set_disabled(window, cfg.audio.muted, theme);
            self.alerts_volume
                .set_disabled(window, cfg.audio.muted, theme);
            self.ui_volume.set_disabled(window, cfg.audio.muted, theme);
            if !self.master_volume.is_dragging() {
                self.master_volume
                    .set_value(window, f32::from(cfg.audio.master_volume), theme);
            }
            if !self.alerts_volume.is_dragging() {
                self.alerts_volume
                    .set_value(window, f32::from(cfg.audio.alerts_volume), theme);
            }
            if !self.ui_volume.is_dragging() {
                self.ui_volume
                    .set_value(window, f32::from(cfg.audio.ui_volume), theme);
            }
            self.reset_all_btn
                .set_disabled(window, cfg.audio.cue_overrides.is_empty(), theme);
            for row in &mut self.cue_rows {
                let effective = cfg
                    .audio
                    .cue_overrides
                    .get(row.cue_id.as_str())
                    .map(SmolStr::as_str)
                    .unwrap_or_else(|| row.default_preset.as_str());
                let sel = preset_index_by_str(effective)
                    .or_else(|| preset_index(row.default_preset))
                    .map(usize::from);
                row.select.set_selected(window, sel, theme);
                row.reset_btn.set_disabled(
                    window,
                    !cfg.audio.cue_overrides.contains_key(row.cue_id.as_str()),
                    theme,
                );
            }
            if !any_dragging {
                self.last_synced_audio = cfg.audio.clone();
            }
        }
    }
}

fn mount_volume_slider_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    initial: u8,
    muted: bool,
    channel: AudioVolumeChannel,
    actions: &ActionQueue,
) -> SliderHandle {
    let (_, slot) = SettingRow::new(label.clone()).mount(ui, parent);
    let change_actions = actions.clone();
    let commit_actions = actions.clone();
    let handle = Slider::new(0.0, 100.0, f32::from(initial.min(100)))
        .step(1.0)
        .page_step(10.0)
        .size(ControlSize::Sm)
        .width(px(160.0))
        .value_text(format_volume_percent)
        .disabled(muted)
        .mount_with_commit(
            ui,
            slot,
            move |v| {
                let val = v.round().clamp(0.0, 100.0) as u8;
                push_action(
                    &change_actions,
                    SettingsAction::Appearance(AppearanceAction::PreviewAudioVolume {
                        channel,
                        value: val,
                    }),
                );
            },
            move |v| {
                let val = v.round().clamp(0.0, 100.0) as u8;
                push_action(
                    &commit_actions,
                    SettingsAction::Appearance(AppearanceAction::CommitAudioVolume {
                        channel,
                        value: val,
                    }),
                );
            },
        );
    ui.window.set_a11y_label(handle.hit_node(), label);
    handle
}

pub(super) fn mount_appearance(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> AppearanceView {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let theme_card = SectionCard::new()
        .title(tr.text("settings_ui.appearance.title"))
        .mount(ui, parent);

    let (_, scheme_slot) =
        SettingRow::new(tr.text("shell.settings.market_color_scheme")).mount(ui, theme_card);
    let scheme_selected = match cfg.market_color_scheme {
        MarketColorScheme::International => 0,
        MarketColorScheme::Asia => 1,
    };
    let scheme_actions = actions.clone();
    let market = Select::new(
        vec![
            SelectOption::new(
                "international",
                tr.text("shell.settings.market_color_international"),
            ),
            SelectOption::new("asia", tr.text("shell.settings.market_color_asia")),
        ],
        Some(scheme_selected),
    )
    .size(ControlSize::Sm)
    .width(px(210.0))
    .mount_with(ui, scheme_slot, move |idx| {
        let next = if idx == 0 {
            MarketColorScheme::International
        } else {
            MarketColorScheme::Asia
        };
        push_action(
            &scheme_actions,
            SettingsAction::Appearance(AppearanceAction::SetMarketColorScheme(next)),
        );
    });

    Separator::horizontal().mount(ui, theme_card);

    let (_, motion_slot) =
        SettingRow::new(tr.text("shell.settings.reduce_motion")).mount(ui, theme_card);
    let motion_actions = actions.clone();
    let reduce_motion = Switch::new(cfg.reduce_motion).mount_with(ui, motion_slot, move || {
        push_action(
            &motion_actions,
            SettingsAction::Appearance(AppearanceAction::ToggleReduceMotion),
        );
    });

    let lang_card = SectionCard::new()
        .title(tr.text("settings_ui.appearance.language"))
        .description(tr.text("settings_ui.appearance.language_description"))
        .mount(ui, parent);
    let (_, lang_slot) =
        SettingRow::new(tr.text("settings_ui.appearance.language")).mount(ui, lang_card);
    let lang_selected = match cfg.locale {
        Locale::En => 0,
        Locale::ZhCn => 1,
    };
    let lang_actions = actions.clone();
    let lang = Select::new(
        vec![
            SelectOption::new("en", tr.text("settings_ui.appearance.language_en")),
            SelectOption::new("zh-CN", tr.text("settings_ui.appearance.language_zh_cn")),
        ],
        Some(lang_selected),
    )
    .size(ControlSize::Sm)
    .width(px(210.0))
    .mount_with(ui, lang_slot, move |idx| {
        let next = if idx == 0 { Locale::En } else { Locale::ZhCn };
        push_action(
            &lang_actions,
            SettingsAction::Appearance(AppearanceAction::SetLocale(next)),
        );
    });

    let sound_card = SectionCard::new()
        .title(tr.text("settings_ui.appearance.audio.title"))
        .description(tr.text("settings_ui.appearance.audio.description"))
        .mount(ui, parent);
    let mute_label = tr.text("settings_ui.appearance.audio.mute");
    let (_, mute_slot) = SettingRow::new(mute_label.clone())
        .description(tr.text("settings_ui.appearance.audio.mute_description"))
        .mount(ui, sound_card);
    let mute_actions = actions.clone();
    let audio_muted = Switch::new(cfg.audio.muted).mount_with(ui, mute_slot, move || {
        push_action(
            &mute_actions,
            SettingsAction::Appearance(AppearanceAction::ToggleAudioMuted),
        );
    });
    ui.window.set_a11y_label(audio_muted.root(), mute_label);

    Separator::horizontal().mount(ui, sound_card);

    let master_volume = mount_volume_slider_row(
        ui,
        sound_card,
        tr.text("settings_ui.appearance.audio.master_volume"),
        cfg.audio.master_volume,
        cfg.audio.muted,
        AudioVolumeChannel::Master,
        actions,
    );
    let alerts_volume = mount_volume_slider_row(
        ui,
        sound_card,
        tr.text("settings_ui.appearance.audio.alerts_volume"),
        cfg.audio.alerts_volume,
        cfg.audio.muted,
        AudioVolumeChannel::Alerts,
        actions,
    );
    let ui_volume = mount_volume_slider_row(
        ui,
        sound_card,
        tr.text("settings_ui.appearance.audio.ui_volume"),
        cfg.audio.ui_volume,
        cfg.audio.muted,
        AudioVolumeChannel::Ui,
        actions,
    );

    let widget_card = SectionCard::new().mount(ui, parent);
    let hdr_row = ui.mount_box(
        widget_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.md, px(0.0)),
        VisualStyle::default(),
    );
    let hdr_left = ui.mount_box(
        hdr_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xxs),
        VisualStyle::default(),
    );
    ui.mount_text(
        hdr_left,
        tr.text("settings_ui.appearance.audio.widget_sounds_title"),
        TextRole::SectionTitle,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        hdr_left,
        tr.text("settings_ui.appearance.audio.widget_sounds_description"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );
    let reset_all_actions = actions.clone();
    let reset_all_btn = Button::new(tr.text("settings_ui.appearance.audio.reset_all"))
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Sm)
        .leading_icon(IconName::ArrowCounterClockwise)
        .disabled(cfg.audio.cue_overrides.is_empty())
        .mount_with(ui, hdr_row, move || {
            push_action(
                &reset_all_actions,
                SettingsAction::Appearance(AppearanceAction::ResetAllAudioDefaults),
            );
        });

    let preset_options: Vec<SelectOption> = BUILTIN_PRESETS
        .iter()
        .map(|meta| SelectOption::new(meta.id.as_str(), tr.text(meta.label_key)))
        .collect();
    let preview_tip = tr.text("settings_ui.appearance.audio.preview_tooltip");
    let reset_tip = tr.text("settings_ui.appearance.audio.reset_default_tooltip");

    let mut cue_rows = Vec::new();
    for reg in ctx.registry.iter() {
        let desc = reg.descriptor();
        if desc.sound_cues.is_empty() {
            continue;
        }
        Separator::horizontal().mount(ui, widget_card);
        let group_hdr = ui.mount_box(
            widget_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0))
                .padding(LogicalEdges::new(px(0.0), sp.xxs, px(0.0), px(0.0))),
            VisualStyle::default(),
        );
        Icon::new(desc.icon)
            .icon_size(IconSize::Sm)
            .color(ui.theme.palette.text_secondary)
            .mount(ui, group_hdr);
        ui.mount_text(
            group_hdr,
            tr.text(desc.display_name_key),
            TextRole::PanelTitle,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );

        for cue in desc.sound_cues {
            let cue_label = tr.text(cue.label_key);
            let (_, cue_slot) = SettingRow::new(cue_label.clone()).mount(ui, widget_card);

            let effective = cfg
                .audio
                .cue_overrides
                .get(cue.cue_id.as_str())
                .map(SmolStr::as_str)
                .unwrap_or_else(|| cue.default_preset.as_str());
            let selected_idx = preset_index_by_str(effective)
                .or_else(|| preset_index(cue.default_preset))
                .map(usize::from);
            let is_overridden = cfg.audio.cue_overrides.contains_key(cue.cue_id.as_str());

            let cue_id = SmolStr::new_static(cue.cue_id.as_str());
            let select_actions = actions.clone();
            let select_cue_id = cue_id.clone();
            let select = Select::new(preset_options.clone(), selected_idx)
                .size(ControlSize::Sm)
                .width(px(180.0))
                .max_popup_height(px(320.0))
                .mount_with(ui, cue_slot, move |idx| {
                    if let Some(meta) = BUILTIN_PRESETS.get(idx) {
                        push_action(
                            &select_actions,
                            SettingsAction::Appearance(AppearanceAction::SetCuePreset {
                                cue_id: select_cue_id.clone(),
                                preset_id: SmolStr::new_static(meta.id.as_str()),
                            }),
                        );
                    }
                });

            let preview_actions = actions.clone();
            let preview_cue_id = cue_id.clone();
            IconButton::new(
                IconName::Play,
                format_smolstr!("{preview_tip}: {cue_label}"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .tooltip(preview_tip.clone())
            .mount_with(ui, cue_slot, move || {
                push_action(
                    &preview_actions,
                    SettingsAction::Appearance(AppearanceAction::PreviewCue {
                        cue_id: preview_cue_id.clone(),
                    }),
                );
            });

            let reset_actions = actions.clone();
            let reset_cue_id = cue_id.clone();
            let reset_btn = IconButton::new(
                IconName::ArrowCounterClockwise,
                format_smolstr!("{reset_tip}: {cue_label}"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .tooltip(reset_tip.clone())
            .disabled(!is_overridden)
            .mount_with(ui, cue_slot, move || {
                push_action(
                    &reset_actions,
                    SettingsAction::Appearance(AppearanceAction::ResetCueDefault {
                        cue_id: reset_cue_id.clone(),
                    }),
                );
            });

            cue_rows.push(CueRowHandles {
                cue_id,
                default_preset: cue.default_preset,
                select,
                reset_btn,
            });
        }
    }

    AppearanceView {
        market,
        reduce_motion,
        lang,
        audio_muted,
        master_volume,
        alerts_volume,
        ui_volume,
        reset_all_btn,
        cue_rows,
        last_synced_audio: cfg.audio.clone(),
    }
}

pub(super) fn mount_time_zone(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &AppConfig,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let current_hours = cfg.data_time_zone.hours();

    let card = SectionCard::new()
        .title(tr.text("settings_ui.data_format.time_zone"))
        .description(tr.text("settings_ui.data_format.description"))
        .mount(ui, parent);

    let step_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.md, px(0.0)),
        VisualStyle::default(),
    );

    let left = ui.mount_box(
        step_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    Badge::new(format_utc_offset(current_hours))
        .tone(BadgeTone::Accent)
        .mount(ui, left);
    ui.mount_text(
        left,
        format_smolstr!(
            "{} .. {}",
            format_utc_offset(DataTimeZone::MIN_HOURS),
            format_utc_offset(DataTimeZone::MAX_HOURS)
        ),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let steppers = ui.mount_box(
        step_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let dec_actions = actions.clone();
    Button::new("-1h")
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .tabular(true)
        .disabled(current_hours <= DataTimeZone::MIN_HOURS)
        .mount_with(ui, steppers, move || {
            let next = current_hours.saturating_sub(1).max(DataTimeZone::MIN_HOURS);
            push_action(
                &dec_actions,
                SettingsAction::Appearance(AppearanceAction::SetTimeZone(next)),
            );
        });
    let inc_actions = actions.clone();
    Button::new("+1h")
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .tabular(true)
        .disabled(current_hours >= DataTimeZone::MAX_HOURS)
        .mount_with(ui, steppers, move || {
            let next = current_hours.saturating_add(1).min(DataTimeZone::MAX_HOURS);
            push_action(
                &inc_actions,
                SettingsAction::Appearance(AppearanceAction::SetTimeZone(next)),
            );
        });

    Separator::horizontal().mount(ui, card);

    let presets_row = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .gap(sp.sm, sp.sm),
        VisualStyle::default(),
    );
    for preset in &TIME_ZONE_PRESETS {
        let label = match tr.locale() {
            Locale::En => SmolStr::new_static(preset.label_en),
            Locale::ZhCn => SmolStr::new_static(preset.label_zh),
        };
        let is_active = current_hours == preset.offset;
        let offset = preset.offset;
        let preset_actions = actions.clone();
        Button::new(label)
            .tone(if is_active {
                ButtonTone::Primary
            } else {
                ButtonTone::Default
            })
            .size(ControlSize::Sm)
            .active(is_active)
            .mount_with(ui, presets_row, move || {
                push_action(
                    &preset_actions,
                    SettingsAction::Appearance(AppearanceAction::SetTimeZone(offset)),
                );
            });
    }

    Separator::horizontal().mount(ui, card);

    let grid = ui.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(0.0), sp.xxs))
            .gap(sp.xs, sp.xs),
        VisualStyle::default(),
    );
    for hours in DataTimeZone::MIN_HOURS..=DataTimeZone::MAX_HOURS {
        let is_active = current_hours == hours;
        let cell_actions = actions.clone();
        Button::new(format_utc_offset(hours))
            .tone(if is_active {
                ButtonTone::Primary
            } else {
                ButtonTone::Default
            })
            .size(ControlSize::Xs)
            .active(is_active)
            .tabular(true)
            .mount_with(ui, grid, move || {
                push_action(
                    &cell_actions,
                    SettingsAction::Appearance(AppearanceAction::SetTimeZone(hours)),
                );
            });
    }
}
