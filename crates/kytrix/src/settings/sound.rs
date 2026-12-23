use std::{str::FromStr, sync::Arc};

use audio::{
    catalog::{BUILTIN_PRESETS, preset_index, preset_index_by_str},
    types::{AudioPriority, SoundPresetId},
};
use config::schema::{AppConfig, AudioSettings};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        forms::{SectionCard, SettingRow},
        select::{Combobox, ComboboxHandle, Select, SelectHandle, SelectOption},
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

const COMBOBOX_THRESHOLD: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioVolumeChannel {
    Master,
    Alerts,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SoundAction {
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
    }
}

fn format_volume_percent(value: f32) -> SmolStr {
    format_smolstr!("{}%", value.round().clamp(0.0, 100.0) as u8)
}

pub(super) fn apply_action(
    action: SoundAction,
    ctx: &SettingsContext<'_>,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    match action {
        SoundAction::PreviewAudioVolume { channel, value } => {
            let mut preview = ctx.services.config.current().audio.clone();
            set_audio_channel(&mut preview, channel, value);
            ctx.services
                .audio
                .apply_policy(&audio_policy_from_settings(&preview));
            return Ok(());
        }
        SoundAction::PreviewCue { cue_id } => {
            let _ = ctx.services.audio.play_cue(cue_id.as_str());
            return Ok(());
        }
        _ => {}
    }

    let mut preview_after: Option<(SmolStr, SmolStr)> = None;
    let result = match action {
        SoundAction::ToggleAudioMuted => ctx.services.config.update(|cfg| {
            cfg.audio.muted = !cfg.audio.muted;
            Ok(())
        }),
        SoundAction::CommitAudioVolume { channel, value } => ctx.services.config.update(|cfg| {
            set_audio_channel(&mut cfg.audio, channel, value);
            Ok(())
        }),
        SoundAction::SetCuePreset { cue_id, preset_id } => {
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
        SoundAction::ResetCueDefault { cue_id } => ctx.services.config.update(|cfg| {
            cfg.audio.cue_overrides.remove(cue_id.as_str());
            Ok(())
        }),
        SoundAction::ResetAllAudioDefaults => ctx.services.config.update(|cfg| {
            cfg.audio.cue_overrides.clear();
            Ok(())
        }),
        SoundAction::PreviewAudioVolume { .. } | SoundAction::PreviewCue { .. } => {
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
                let priority = find_cue_descriptor(ctx.registry, cue_id.as_str())
                    .map_or(AudioPriority::High, |d| d.priority);
                let _ = ctx.services.audio.play_preset(preset, priority);
            }
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        Err(err) => Err(SmolStr::new(err.to_string())),
    }
}

enum PresetPickerHandle {
    Select(SelectHandle),
    Combobox(ComboboxHandle),
}

impl PresetPickerHandle {
    fn set_selected(&mut self, window: &mut Window, selected: Option<usize>, theme: &Theme) {
        match self {
            Self::Select(handle) => {
                handle.set_selected(window, selected, theme);
            }
            Self::Combobox(handle) => {
                handle.set_selected(window, selected, theme);
            }
        }
    }
}

struct CueRowHandles {
    cue_id: SmolStr,
    default_preset: SoundPresetId,
    picker: PresetPickerHandle,
    reset_btn: ButtonHandle,
}

pub(super) struct SoundView {
    audio_muted: SwitchHandle,
    master_volume: SliderHandle,
    alerts_volume: SliderHandle,
    reset_all_btn: ButtonHandle,
    cue_rows: Vec<CueRowHandles>,
    last_cfg: Arc<AppConfig>,
    was_dragging: bool,
}

impl SoundView {
    pub(super) fn sync(&mut self, window: &mut Window, cfg: &Arc<AppConfig>, theme: &Theme) {
        let any_dragging = self.master_volume.is_dragging() || self.alerts_volume.is_dragging();
        let drag_finished = self.was_dragging && !any_dragging;
        self.was_dragging = any_dragging;

        if Arc::ptr_eq(&self.last_cfg, cfg) && !drag_finished {
            return;
        }

        if cfg.audio != self.last_cfg.audio || drag_finished {
            self.audio_muted.set_checked(window, cfg.audio.muted, theme);
            self.master_volume
                .set_disabled(window, cfg.audio.muted, theme);
            self.alerts_volume
                .set_disabled(window, cfg.audio.muted, theme);
            if !self.master_volume.is_dragging() {
                self.master_volume
                    .set_value(window, f32::from(cfg.audio.master_volume), theme);
            }
            if !self.alerts_volume.is_dragging() {
                self.alerts_volume
                    .set_value(window, f32::from(cfg.audio.alerts_volume), theme);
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
                row.picker.set_selected(window, sel, theme);
                row.reset_btn.set_disabled(
                    window,
                    !cfg.audio.cue_overrides.contains_key(row.cue_id.as_str()),
                    theme,
                );
            }
        }
        self.last_cfg = Arc::clone(cfg);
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
                    SettingsAction::Sound(SoundAction::PreviewAudioVolume {
                        channel,
                        value: val,
                    }),
                );
            },
            move |v| {
                let val = v.round().clamp(0.0, 100.0) as u8;
                push_action(
                    &commit_actions,
                    SettingsAction::Sound(SoundAction::CommitAudioVolume {
                        channel,
                        value: val,
                    }),
                );
            },
        );
    ui.window.set_a11y_label(handle.hit_node(), label);
    handle
}

pub(super) fn mount_sound(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    cfg: &Arc<AppConfig>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> SoundView {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;

    let sound_card = SectionCard::new()
        .title(tr.text("settings_ui.sound.title"))
        .description(tr.text("settings_ui.sound.description"))
        .mount(ui, parent);
    let mute_label = tr.text("settings_ui.sound.mute");
    let (_, mute_slot) = SettingRow::new(mute_label.clone())
        .description(tr.text("settings_ui.sound.mute_description"))
        .mount(ui, sound_card);
    let mute_actions = actions.clone();
    let audio_muted = Switch::new(cfg.audio.muted).mount_with(ui, mute_slot, move || {
        push_action(
            &mute_actions,
            SettingsAction::Sound(SoundAction::ToggleAudioMuted),
        );
    });
    ui.window.set_a11y_label(audio_muted.root(), mute_label);

    Separator::horizontal().mount(ui, sound_card);

    let master_volume = mount_volume_slider_row(
        ui,
        sound_card,
        tr.text("settings_ui.sound.master_volume"),
        cfg.audio.master_volume,
        cfg.audio.muted,
        AudioVolumeChannel::Master,
        actions,
    );
    let alerts_volume = mount_volume_slider_row(
        ui,
        sound_card,
        tr.text("settings_ui.sound.alerts_volume"),
        cfg.audio.alerts_volume,
        cfg.audio.muted,
        AudioVolumeChannel::Alerts,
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
        tr.text("settings_ui.sound.widget_sounds_title"),
        TextRole::SectionTitle,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        hdr_left,
        tr.text("settings_ui.sound.widget_sounds_description"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );
    let reset_all_actions = actions.clone();
    let reset_all_btn = Button::new(tr.text("settings_ui.sound.reset_all"))
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Sm)
        .leading_icon(IconName::ArrowCounterClockwise)
        .disabled(cfg.audio.cue_overrides.is_empty())
        .mount_with(ui, hdr_row, move || {
            push_action(
                &reset_all_actions,
                SettingsAction::Sound(SoundAction::ResetAllAudioDefaults),
            );
        });

    let preset_options: Vec<SelectOption> = BUILTIN_PRESETS
        .iter()
        .map(|meta| SelectOption::new(meta.id.as_str(), meta.display_name))
        .collect();
    let use_combobox = preset_options.len() >= COMBOBOX_THRESHOLD;
    let search_placeholder = tr.text("settings_ui.sound.search_preset_placeholder");
    let empty_label = tr.text("settings_ui.sound.no_matching_preset");
    let preview_tip = tr.text("settings_ui.sound.preview_tooltip");
    let reset_tip = tr.text("settings_ui.sound.reset_default_tooltip");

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
            let picker = if use_combobox {
                let combobox = Combobox::new(preset_options.clone(), selected_idx)
                    .size(ControlSize::Sm)
                    .width(px(180.0))
                    .popup_min_width(px(220.0))
                    .max_popup_height(px(320.0))
                    .search_placeholder(search_placeholder.clone())
                    .empty_label(empty_label.clone())
                    .mount_with(ui, cue_slot, move |idx| {
                        if let Some(meta) = BUILTIN_PRESETS.get(idx) {
                            push_action(
                                &select_actions,
                                SettingsAction::Sound(SoundAction::SetCuePreset {
                                    cue_id: select_cue_id.clone(),
                                    preset_id: SmolStr::new_static(meta.id.as_str()),
                                }),
                            );
                        }
                    });
                PresetPickerHandle::Combobox(combobox)
            } else {
                let select = Select::new(preset_options.clone(), selected_idx)
                    .size(ControlSize::Sm)
                    .width(px(180.0))
                    .max_popup_height(px(320.0))
                    .mount_with(ui, cue_slot, move |idx| {
                        if let Some(meta) = BUILTIN_PRESETS.get(idx) {
                            push_action(
                                &select_actions,
                                SettingsAction::Sound(SoundAction::SetCuePreset {
                                    cue_id: select_cue_id.clone(),
                                    preset_id: SmolStr::new_static(meta.id.as_str()),
                                }),
                            );
                        }
                    });
                PresetPickerHandle::Select(select)
            };

            let preview_actions = actions.clone();
            let preview_cue_id = cue_id.clone();
            Button::icon(
                IconName::Play,
                format_smolstr!("{preview_tip}: {cue_label}"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .tooltip(preview_tip.clone())
            .mount_with(ui, cue_slot, move || {
                push_action(
                    &preview_actions,
                    SettingsAction::Sound(SoundAction::PreviewCue {
                        cue_id: preview_cue_id.clone(),
                    }),
                );
            });

            let reset_actions = actions.clone();
            let reset_cue_id = cue_id.clone();
            let reset_btn = Button::icon(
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
                    SettingsAction::Sound(SoundAction::ResetCueDefault {
                        cue_id: reset_cue_id.clone(),
                    }),
                );
            });

            cue_rows.push(CueRowHandles {
                cue_id,
                default_preset: cue.default_preset,
                picker,
                reset_btn,
            });
        }
    }

    SoundView {
        audio_muted,
        master_volume,
        alerts_volume,
        reset_all_btn,
        cue_rows,
        last_cfg: Arc::clone(cfg),
        was_dragging: false,
    }
}
