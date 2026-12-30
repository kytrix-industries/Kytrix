use smol_str::SmolStr;

use crate::{
    app::Window,
    canvas::{CanvasContent, CanvasLayer, DiscInstance},
    color::Color,
    context::UiContext,
    controls::icon::IconName,
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Clip, LayoutStyle, VisualStyle},
    theme::{IconSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

pub struct GlassPanel {
    pub layout: LayoutStyle,
}

impl Default for GlassPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassPanel {
    pub fn new() -> Self {
        Self {
            layout: LayoutStyle::default().column(),
        }
    }

    setters! { val layout: LayoutStyle; }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let mut l = self.layout.clone();
        l.clip = Clip::Rounded(CornerRadii::all(ctx.theme.radius.base));
        let n = ctx.mount_surface(parent, SurfaceRole::GlassPanel, l);
        ctx.set_a11y(n, accesskit::Role::Group, "panel", None);
        n
    }
}

pub struct Separator {
    pub horizontal: bool,
    pub margin: LogicalPx,
}

impl Separator {
    pub const fn horizontal() -> Self {
        Self {
            horizontal: true,
            margin: px(0.0),
        }
    }

    pub const fn vertical() -> Self {
        Self {
            horizontal: false,
            margin: px(0.0),
        }
    }

    setters! { const margin: LogicalPx; }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let layout = if self.horizontal {
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0)
                .margin(LogicalEdges::xy(px(0.0), self.margin))
        } else {
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .margin(LogicalEdges::xy(self.margin, px(0.0)))
        };
        ctx.mount_box(
            parent,
            layout,
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        )
    }
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct StatusBeacon {
        diameter: LogicalPx = px(8.0),
        radius: f32 = 2.5,
        glow_scale: f32 = 0.0,
    }
    const new(color: Color => color: Color = color)
    setters {
        const diameter: LogicalPx;
        const radius: f32;
        const glow_scale: f32;
    }
}

impl StatusBeacon {
    fn build_canvas_content(&self, theme: &Theme) -> CanvasContent {
        let half = self.diameter.0 * 0.5;
        let mut disc = DiscInstance::new(
            LogicalPoint::new(px(half), px(half)),
            self.radius,
            self.color,
        );
        if self.glow_scale > 0.0 {
            let g = theme.palette.glow;
            disc = disc.with_glow(g.beacon_width * self.glow_scale, g.beacon_alpha);
        }
        let mut content = CanvasContent::default();
        content.layers.push(CanvasLayer::Discs(vec![disc]));
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let content = self.build_canvas_content(&ctx.theme);
        ctx.mount_canvas_internal(
            parent,
            content,
            LayoutStyle::default()
                .size(self.diameter, self.diameter)
                .flex_shrink(0.0),
        )
    }

    pub fn update_node(&self, window: &mut Window, theme: &Theme, node: NodeId) {
        if !window.is_alive(node) {
            return;
        }
        window.set_canvas_internal(node, self.build_canvas_content(theme));
    }
}

widget_struct! {
    pub struct EmptyState {
        description: Option<SmolStr> = None,
        icon: Option<IconName> = Some(IconName::Info),
    }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        into_some description: SmolStr;
        const icon: Option<IconName>;
    }
}

impl EmptyState {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let (sp, p) = (ctx.theme.spacing, ctx.theme.palette);
        let b = ctx.mount_box_plain(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg))
                .gap(sp.sm, sp.sm),
        );
        if let Some(icon) = self.icon {
            ctx.icon(b, icon, IconSize::Md.px().0, p.text_muted);
        }
        ctx.text(
            b,
            self.title.clone(),
            TextRole::PanelTitle,
            p.text_secondary,
        );
        if let Some(desc) = &self.description {
            ctx.text(b, desc.clone(), TextRole::Meta, p.text_muted);
        }
        b
    }
}
