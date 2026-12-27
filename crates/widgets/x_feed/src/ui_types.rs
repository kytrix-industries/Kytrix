use data_core::translation::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::domains::{XMedia, XPost, XSelection, XUserProfile};
use market_model::instrument::ListingKey;
use smol_str::SmolStr;
use ui::math::LogicalPoint;

use crate::{
    config::{AssetClassPreference, CryptoSpotVenue},
    engine::{IndexedPost, SelectionsSummary},
    text::post_effective_media,
    translation::TranslationEntryRef,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolbarPopoverKind {
    Filter,
    Market,
    Alerts,
    Ai,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarRenderState {
    pub search_query: SmolStr,
    pub active_popover: Option<ToolbarPopoverKind>,
    pub monitored_count: usize,
    pub paused_count: usize,
    pub active_filter_count: usize,
    pub author_focus_handle: Option<SmolStr>,
    pub show_sparklines: bool,
    pub sound_enabled: bool,
    pub normal_sound: bool,
    pub starred_sound: bool,
    pub keyword_sound: bool,
    pub toast_enabled: bool,
    pub auto_translate: bool,
    pub translation_status: LocalTranslationStatus,
    pub asset_class_preference: AssetClassPreference,
    pub is_narrow: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorPresentation {
    #[default]
    Closed,
    Docked,
    Modal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightboxMediaKind {
    Image,
    Video,
    Gif,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightboxMediaItem {
    pub kind: LightboxMediaKind,
    pub preview_url: SmolStr,
    pub full_url: SmolStr,
    pub playback_url: Option<SmolStr>,
    pub width: u32,
    pub height: u32,
}

impl LightboxMediaItem {
    pub fn from_x_media(media: &XMedia) -> Self {
        match media {
            XMedia::Image {
                image_url,
                width,
                height,
            } => Self {
                kind: LightboxMediaKind::Image,
                preview_url: image_url.clone(),
                full_url: image_url.clone(),
                playback_url: None,
                width: *width,
                height: *height,
            },
            XMedia::Video {
                playback_url,
                thumbnail_url,
                width,
                height,
            } => Self {
                kind: LightboxMediaKind::Video,
                preview_url: thumbnail_url.clone(),
                full_url: thumbnail_url.clone(),
                playback_url: Some(playback_url.clone()),
                width: *width,
                height: *height,
            },
            XMedia::Gif {
                animation_url,
                image_url,
                width,
                height,
            } => Self {
                kind: LightboxMediaKind::Gif,
                preview_url: image_url.clone(),
                full_url: image_url.clone(),
                playback_url: Some(animation_url.clone()),
                width: *width,
                height: *height,
            },
        }
    }
}

pub fn post_lightbox_media(post: &XPost) -> Vec<LightboxMediaItem> {
    post_effective_media(post)
        .iter()
        .map(LightboxMediaItem::from_x_media)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightboxState {
    pub post_id: u64,
    pub post_url: SmolStr,
    pub items: Vec<LightboxMediaItem>,
    pub active_index: usize,
}

impl LightboxState {
    pub fn open(
        post_id: u64,
        post_url: SmolStr,
        items: Vec<LightboxMediaItem>,
        index: usize,
    ) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let clamped = index.min(items.len() - 1);
        Some(Self {
            post_id,
            post_url,
            items,
            active_index: clamped,
        })
    }

    pub fn active_item(&self) -> Option<&LightboxMediaItem> {
        self.items.get(self.active_index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn step_next(&mut self) -> bool {
        if self.items.len() <= 1 {
            return false;
        }
        self.active_index = (self.active_index + 1) % self.items.len();
        true
    }

    pub fn step_prev(&mut self) -> bool {
        if self.items.len() <= 1 {
            return false;
        }
        self.active_index = if self.active_index == 0 {
            self.items.len() - 1
        } else {
            self.active_index - 1
        };
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightboxAction {
    Prev,
    Next,
    SelectIndex(usize),
    OpenOnX(SmolStr),
    Close,
}

pub struct InspectorRenderData<'a> {
    pub post: &'a IndexedPost,
    pub author_profile: Option<&'a XUserProfile>,
    pub reposter_profile: Option<&'a XUserProfile>,
    pub quoted_author_profile: Option<&'a XUserProfile>,
    pub time_hms: SmolStr,
    pub time_date: SmolStr,
    pub time_full_tooltip: SmolStr,
    pub post_url: SmolStr,
    pub is_starred: bool,
    pub tr_state: TranslationEntryRef<'a>,
    pub show_translated: bool,
    pub is_modal: bool,
    pub search_needle_lower: &'a str,
    pub highlight_keywords: &'a [SmolStr],
    pub media_items: Vec<LightboxMediaItem>,
    pub model_missing: bool,
    pub locale: Locale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectorAction {
    TranslateOrToggle(u64),
    CopyText(u64),
    CopyLink(SmolStr),
    OpenOnX(SmolStr),
    OpenLightbox {
        post_id: u64,
        media_index: usize,
    },
    PublishSpotTicker {
        listing: ListingKey,
        symbol: SmolStr,
    },
    Close,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AccountsResolveState {
    #[default]
    Idle,
    Resolving {
        request_id: u64,
        query: SmolStr,
    },
    Resolved(XUserProfile),
    Error(SmolStr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountsModalRow {
    pub selection: XSelection,
    pub profile: Option<XUserProfile>,
    pub is_starred: bool,
    pub is_muted: bool,
    pub is_removing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountsModalState {
    pub open: bool,
    pub resolve_input: SmolStr,
    pub resolve_validation_error: Option<SmolStr>,
    pub resolve_state: AccountsResolveState,
    pub filter_query: SmolStr,
    pub summary: SelectionsSummary,
    pub rows: Vec<AccountsModalRow>,
    pub is_adding_user_id: Option<u64>,
    pub is_removing_user_id: Option<u64>,
    pub loading: bool,
    pub error_banner: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountsModalAction {
    ResolveInputChanged(SmolStr),
    ResolveSubmit,
    AddResolvedAccount(u64),
    FilterQueryChanged(SmolStr),
    RemoveAccount(u64),
    ToggleStarred(u64),
    ToggleMute(u64),
    RetryLoad,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyViewKind {
    LoggedOut,
    Unentitled,
    Loading,
    NoAccounts,
    WaitingForPosts,
    NoFilteredMatches,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub enum XFeedUiAction {
    OpenAccountsModal,
    SearchChanged(SmolStr),
    ToggleToolbarPopover(ToolbarPopoverKind),
    ToolbarPopoverDismissed(u64),
    ToggleShowReposts,
    ToggleShowQuotes,
    ToggleMediaOnly,
    ToggleStarredOnly,
    ToggleShowThumbnails,
    AddHighlightKeyword(SmolStr),
    RemoveHighlightKeyword(SmolStr),
    AddMuteKeyword(SmolStr),
    RemoveMuteKeyword(SmolStr),
    ResetFilters,
    ClearAuthorFocus,
    ToggleShowSparklines,
    MoveCryptoVenueUp(CryptoSpotVenue),
    MoveCryptoVenueDown(CryptoSpotVenue),
    SetAssetClassPreference(AssetClassPreference),
    ToggleSoundEnabled,
    ToggleNormalSound,
    ToggleStarredSound,
    ToggleKeywordSound,
    ToggleToastEnabled,
    ToggleAutoTranslate,
    SelectPost(u64),
    OpenPostDetail(u64),
    OpenLightbox {
        post_id: u64,
        media_index: usize,
    },
    PublishSpotTicker {
        listing: ListingKey,
        symbol: SmolStr,
    },
    FocusAuthor(u64),
    ToggleStarredAuthor(u64),
    ToggleMuteAuthor(u64),
    TogglePostTranslation(u64),
    CopyPostText(u64),
    CopyPostLink(u64),
    OpenPostOnX(u64),
    JumpToNew,
    ScrollTo(f32),
    ScrollDelta(f32),
    KeyArrowUp,
    KeyArrowDown,
    KeyEnter,
    KeyEscape,
    FocusSearch,
    ContextMenu {
        post_id: u64,
        pos: LogicalPoint,
    },
    ContextMenuClosed(u64),
    Inspector(InspectorAction),
    Lightbox(LightboxAction),
    AccountsModal(AccountsModalAction),
    UpgradePlans,
    Retry,
}
