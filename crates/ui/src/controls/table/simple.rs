use std::{hash::Hash, marker::PhantomData, sync::Arc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::BadgeTone,
        table::{
            grid::{Table, TableConfig, TableHandle, TableStats},
            spec::{ColumnSpec, TableSortState, apply_column_layout},
            text_cells::{
                BadgeCell, BadgeCellHandle, NumericCell, NumericCellHandle, TextCell,
                TextCellHandle,
            },
        },
        virtual_list::{ListOverlayState, RowBindMeta, RowSlot, RowSlotHost},
    },
    internal::layout_helpers::{ls, row_c},
    math::{LogicalEdges, px},
    theme::{TextRole, Theme},
    tree::NodeId,
};

#[derive(Clone, Debug, PartialEq)]
pub enum SimpleCell {
    Text {
        text: SmolStr,
        color: Option<Color>,
    },
    Numeric {
        text: SmolStr,
        color: Option<Color>,
        dimmed_decimal: bool,
    },
    Badge {
        text: SmolStr,
        tone: BadgeTone,
    },
}

impl SimpleCell {
    pub fn text(text: impl Into<SmolStr>) -> Self {
        Self::Text {
            text: text.into(),
            color: None,
        }
    }

    pub fn text_colored(text: impl Into<SmolStr>, color: Color) -> Self {
        Self::Text {
            text: text.into(),
            color: Some(color),
        }
    }

    pub fn numeric(text: impl Into<SmolStr>) -> Self {
        Self::Numeric {
            text: text.into(),
            color: None,
            dimmed_decimal: false,
        }
    }

    pub fn numeric_colored(text: impl Into<SmolStr>, color: Color, dimmed_decimal: bool) -> Self {
        Self::Numeric {
            text: text.into(),
            color: Some(color),
            dimmed_decimal,
        }
    }

    pub fn badge(text: impl Into<SmolStr>, tone: BadgeTone) -> Self {
        Self::Badge {
            text: text.into(),
            tone,
        }
    }
}

enum SimpleCellNode {
    Text(TextCellHandle),
    Numeric(NumericCellHandle),
    Badge(BadgeCellHandle),
}

struct SimpleBindContext<'a> {
    columns: &'a [ColumnSpec],
    table_w: f32,
    padding_x: f32,
    col_gap: f32,
}

struct SimpleRowSlot {
    inner: NodeId,
    cells: Vec<(NodeId, SimpleCellNode, bool)>,
    last_pad_gap: Option<(f32, f32)>,
}

impl RowSlot for SimpleRowSlot {
    type Item<'a> = &'a [SimpleCell];
    type Context<'a> = SimpleBindContext<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let inner = ctx.mount_box_plain(
            host.row_node,
            row_c(6.0)
                .width_percent(1.0)
                .height_percent(1.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .overflow_hidden(),
        );
        ctx.set_pointer_transparent(inner);
        Self {
            inner,
            cells: Vec::new(),
            last_pad_gap: Some((8.0, 6.0)),
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let next_pg = (user.padding_x, user.col_gap);
        if self.last_pad_gap != Some(next_pg) {
            self.last_pad_gap = Some(next_pg);
            let _ = ctx.window.set_layout_style(
                self.inner,
                row_c(user.col_gap)
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(user.padding_x), px(0.0)))
                    .overflow_hidden(),
            );
        }
        let p = ctx.theme.palette;
        let col_count = user.columns.len();
        for idx in 0..col_count {
            let col = &user.columns[idx];
            let visible = col.is_visible_at(user.table_w);
            let cell_data = item.get(idx);
            let needs_mount = match (self.cells.get(idx), cell_data) {
                (None, _) => true,
                (Some((_, SimpleCellNode::Text(_), _)), Some(SimpleCell::Text { .. }))
                | (Some((_, SimpleCellNode::Numeric(_), _)), Some(SimpleCell::Numeric { .. }))
                | (Some((_, SimpleCellNode::Badge(_), _)), Some(SimpleCell::Badge { .. })) => false,
                (Some(_), None) => false,
                (Some(_), Some(_)) => true,
            };
            if needs_mount {
                let lay = if visible {
                    apply_column_layout(col, ls().row().align_center().overflow_hidden())
                } else {
                    ls().display_none()
                };
                let (node_id, cell_node) = match cell_data {
                    Some(SimpleCell::Numeric { .. }) => {
                        let h = NumericCell::new(p.text_primary)
                            .align(col.align.to_text_align())
                            .layout(lay)
                            .mount(ctx, self.inner, "");
                        (h.node(), SimpleCellNode::Numeric(h))
                    }
                    Some(SimpleCell::Badge { tone, .. }) => {
                        let h = BadgeCell::new(*tone)
                            .align(col.align.to_text_align())
                            .layout(lay)
                            .mount(ctx, self.inner, "");
                        (h.root(), SimpleCellNode::Badge(h))
                    }
                    _ => {
                        let h = TextCell::new(TextRole::Body, p.text_primary)
                            .align(col.align.to_text_align())
                            .layout(lay)
                            .mount(ctx, self.inner, "");
                        (h.node(), SimpleCellNode::Text(h))
                    }
                };
                if idx < self.cells.len() {
                    let old_node = self.cells[idx].0;
                    ctx.window.remove_node(old_node);
                    self.cells[idx] = (node_id, cell_node, visible);
                } else {
                    self.cells.push((node_id, cell_node, visible));
                }
            }
            if let Some((node_id, cell_node, last_vis)) = self.cells.get_mut(idx) {
                if *last_vis != visible {
                    *last_vis = visible;
                    let lay = if visible {
                        apply_column_layout(col, ls().row().align_center().overflow_hidden())
                    } else {
                        ls().display_none()
                    };
                    let _ = ctx.window.set_layout_style(*node_id, lay);
                }
                if let Some(data) = cell_data {
                    match (cell_node, data) {
                        (SimpleCellNode::Text(h), SimpleCell::Text { text, color }) => {
                            h.set_color(ctx.window, color.unwrap_or(p.text_primary));
                            h.set_text(ctx.window, text.as_str());
                        }
                        (
                            SimpleCellNode::Numeric(h),
                            SimpleCell::Numeric {
                                text,
                                color,
                                dimmed_decimal,
                            },
                        ) => {
                            let main_c = color.unwrap_or(p.text_primary);
                            if *dimmed_decimal {
                                h.set_dimmed_decimal(
                                    ctx.window,
                                    text.as_str(),
                                    main_c,
                                    p.text_muted,
                                );
                            } else {
                                h.set_color(ctx.window, main_c);
                                h.set_text(ctx.window, text.as_str());
                            }
                        }
                        (SimpleCellNode::Badge(h), SimpleCell::Badge { text, tone }) => {
                            h.set_content(ctx.window, text.as_str(), *tone, &ctx.theme);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        for (_, cell, _) in &mut self.cells {
            match cell {
                SimpleCellNode::Text(h) => h.sync_theme(window, theme, p.text_primary),
                SimpleCellNode::Numeric(h) => h.sync_theme(window, theme, p.text_primary),
                SimpleCellNode::Badge(h) => h.sync_theme(window, theme),
            }
        }
    }
}

pub struct SimpleTable<K> {
    _marker: PhantomData<K>,
}

impl<K: Eq + Hash + Clone + 'static> SimpleTable<K> {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: TableConfig<K>,
    ) -> SimpleTableHandle<K> {
        let columns = config.columns.clone();
        let padding_x = config.padding_x;
        let col_gap = config.col_gap;
        let table = Table::<K, SimpleRowSlot, ()>::mount(ctx, parent, config);
        SimpleTableHandle {
            table,
            columns,
            padding_x,
            col_gap,
        }
    }
}

pub struct SimpleTableHandle<K: Eq + Hash + Clone> {
    table: TableHandle<K, SimpleRowSlot, ()>,
    columns: Vec<ColumnSpec>,
    padding_x: f32,
    col_gap: f32,
}

impl<K: Eq + Hash + Clone + 'static> SimpleTableHandle<K> {
    pub const fn root(&self) -> NodeId {
        self.table.root()
    }

    pub fn header_node(&self) -> Option<NodeId> {
        self.table.header_node()
    }

    pub const fn list_root(&self) -> NodeId {
        self.table.list_root()
    }

    pub fn sync_rows<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        row_at: impl FnMut(usize) -> &'item [SimpleCell],
    ) {
        let rect = ctx.window.node_screen_rect(self.table.root());
        let table_w = if rect.size.width.0.is_finite() && rect.size.width.0 > 0.5 {
            rect.size.width.0
        } else {
            ctx.window.viewport().width.0
        };
        let mut user = SimpleBindContext {
            columns: &self.columns,
            table_w,
            padding_x: self.padding_x,
            col_gap: self.col_gap,
        };
        self.table.sync_rows(ctx, keys, row_at, &mut user);
    }

    pub fn set_sort(&mut self, ctx: &mut UiContext<'_>, sort: Option<TableSortState>) {
        self.table.set_sort(ctx, sort);
    }

    pub fn set_columns(&mut self, ctx: &mut UiContext<'_>, columns: Vec<ColumnSpec>) {
        self.columns = columns.clone();
        self.table.set_columns(ctx, columns, 0);
    }

    pub fn set_overlay_state(&mut self, window: &mut Window, state: ListOverlayState) {
        self.table.set_overlay_state(window, state);
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) -> bool {
        self.table.set_scroll_y(window, y)
    }

    pub fn scroll_y(&self) -> f32 {
        self.table.scroll_y()
    }

    pub fn stats(&self) -> TableStats {
        self.table.stats()
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        self.table.sync_theme(window, theme);
    }
}
