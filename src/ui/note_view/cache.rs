use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use rustc_hash::{FxHashMap, FxHasher};
use smallvec::SmallVec;

use super::layout::build_canvas_note_incremental;
use crate::{
    config::PageWidthMode,
    models::{InlineSpan, NoteBlock, NoteDetail},
    ui::{
        app::{AppState, UiState},
        hitmap::ButtonId,
        theme::Theme,
    },
};
const MAX_NOTE_CACHE_ENTRIES: usize = 64;
pub(super) const MAX_BLOCK_CACHE_ENTRIES: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectLineKind {
    None,
    /// Top-level `Task` first line whose leading span ends with `"  "` (swapped to `"▸ "`).
    TaskFirstLine,
    /// Top-level `HtmlEmbed` body line whose leading span is `"  "` (swapped to accent `"▎ "`).
    HtmlEmbedBody,
}

#[derive(Debug, Clone)]
pub(super) struct RenderedLine {
    pub(super) line: Line<'static>,
    pub(super) block_idx: Option<usize>,
    pub(super) task_checkbox: Option<(usize, u16)>,
    pub(super) has_wikilink: bool,
    pub(super) image_idx: Option<usize>,
    pub(super) html_pill: Option<(u16, u16, usize)>,
    pub(super) action_pills: SmallVec<[(u16, u16, ButtonId); 2]>,
    pub(super) bg_override: Option<Color>,
    pub(super) preserve_bg_on_select: bool,
    pub(super) select_kind: SelectLineKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NoteBaseCacheKey {
    data_gen: u64,
    rel_path: String,
    mtime_ms: i64,
    is_bookmarked: bool,
    blocks_len: usize,
    raw_len: usize,
    images_len: usize,
    width: usize,
    page_width: PageWidthMode,
    show_inline_hrefs: bool,
    inline_images: bool,
    preview_cache_len: usize,
    html_files_len: usize,
    cell_px: (u16, u16),
    theme_key: (Color, Color, Color),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct BlockRenderKey {
    pub(super) block_hash: u64,
    pub(super) env_sig: u64,
    pub(super) width: u16,
    pub(super) block_idx: u32,
    pub(super) image_counter: u32,
    pub(super) flags: u8,
}

#[derive(Clone)]
pub(super) struct CachedCanvasNote {
    pub(super) lines: Arc<[RenderedLine]>,
    pub(super) block_ranges: Arc<[(usize, usize)]>,
    pub(super) body_start: usize,
}

#[derive(Default)]
pub(crate) struct CanvasLinesCache {
    notes: FxHashMap<NoteBaseCacheKey, (u64, u64, CachedCanvasNote)>,
    pub(super) blocks: FxHashMap<BlockRenderKey, (u64, u64, Arc<[RenderedLine]>)>,
    frame_clock: u64,
    access_seq: u64,
    #[cfg(test)]
    pub(super) note_builds: usize,
    #[cfg(test)]
    pub(super) block_builds: usize,
    #[cfg(test)]
    pub(super) block_hits: usize,
}

impl CanvasLinesCache {
    pub(super) fn bump_frame(&mut self) -> u64 {
        self.frame_clock = self.frame_clock.wrapping_add(1);
        self.frame_clock
    }

    fn next_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.wrapping_add(1);
        self.access_seq
    }

    fn get_note(&mut self, key: &NoteBaseCacheKey, frame: u64) -> Option<CachedCanvasNote> {
        let seq = self.next_seq();
        let entry = self.notes.get_mut(key)?;
        entry.0 = frame;
        entry.1 = seq;
        Some(entry.2.clone())
    }

    fn insert_note(&mut self, key: NoteBaseCacheKey, frame: u64, note: CachedCanvasNote) {
        let seq = self.next_seq();
        self.notes.insert(key, (frame, seq, note));
        if self.notes.len() > MAX_NOTE_CACHE_ENTRIES {
            evict_half_lru(&mut self.notes, frame, MAX_NOTE_CACHE_ENTRIES);
        }
    }

    pub(super) fn get_block(
        &mut self,
        key: &BlockRenderKey,
        frame: u64,
    ) -> Option<Arc<[RenderedLine]>> {
        let seq = self.next_seq();
        let entry = self.blocks.get_mut(key)?;
        entry.0 = frame;
        entry.1 = seq;
        #[cfg(test)]
        {
            self.block_hits += 1;
        }
        Some(Arc::clone(&entry.2))
    }

    pub(super) fn insert_block(
        &mut self,
        key: BlockRenderKey,
        frame: u64,
        lines: Arc<[RenderedLine]>,
    ) {
        let seq = self.next_seq();
        self.blocks.insert(key, (frame, seq, lines));
        if self.blocks.len() > MAX_BLOCK_CACHE_ENTRIES {
            evict_half_lru(&mut self.blocks, frame, MAX_BLOCK_CACHE_ENTRIES);
        }
    }
}

fn evict_half_lru<K, V>(
    entries: &mut FxHashMap<K, (u64, u64, V)>,
    current_frame: u64,
    max_entries: usize,
) where
    K: Eq + Hash,
{
    let target_keep = max_entries / 2;
    if entries.len() <= target_keep {
        return;
    }
    let current_frame_count = entries
        .values()
        .filter(|(f, _, _)| *f == current_frame)
        .count();
    let old_count = entries.len() - current_frame_count;
    if old_count > 0 && current_frame_count > target_keep && current_frame_count <= max_entries {
        entries.retain(|_, (f, _, _)| *f == current_frame);
        return;
    }

    let mut seqs: Vec<u64> = entries.values().map(|(_, seq, _)| *seq).collect();
    let pivot_idx = seqs.len().saturating_sub(target_keep);
    let (_, pivot, _) = seqs.select_nth_unstable(pivot_idx);
    let cutoff = *pivot;
    entries.retain(|_, (_, seq, _)| *seq >= cutoff);
}

pub(super) fn compute_block_env_sig(app: &AppState, ui: &UiState, theme: &Theme) -> u64 {
    let mut h = FxHasher::default();
    ui.show_inline_hrefs.hash(&mut h);
    app.cfg.inline_images.hash(&mut h);
    app.preview_cache.len().hash(&mut h);
    app.graphics_caps.cell_px.hash(&mut h);
    theme.no_color.hash(&mut h);
    theme.bg_canvas.hash(&mut h);
    theme.bg_card.hash(&mut h);
    theme.bg_code.hash(&mut h);
    theme.bg_selected.hash(&mut h);
    theme.fg_primary.hash(&mut h);
    theme.fg_secondary.hash(&mut h);
    theme.fg_muted.hash(&mut h);
    theme.accent.hash(&mut h);
    theme.accent_soft.hash(&mut h);
    theme.border.hash(&mut h);
    theme.divider.hash(&mut h);
    theme.success.hash(&mut h);
    theme.warning.hash(&mut h);
    theme.info.hash(&mut h);
    theme.code_fg.hash(&mut h);
    h.finish()
}

pub(super) fn hash_block_content(block: &NoteBlock, app: &AppState, theme: &Theme) -> u64 {
    let mut h = FxHasher::default();
    block.hash(&mut h);
    hash_block_image_previews(block, app, theme, &mut h);
    h.finish()
}

fn hash_block_image_previews(block: &NoteBlock, app: &AppState, theme: &Theme, h: &mut FxHasher) {
    match block {
        NoteBlock::ImageEmbed {
            resolved_path: Some(abs),
            ..
        } if app.cfg.inline_images => {
            let bg_rgb = crate::img_preview::color_to_rgb(theme.bg_canvas, (19, 19, 24));
            let cache_key =
                crate::ui::chrome::inline_preview_cache_key(abs, bg_rgb, app.graphics_caps.cell_px);
            if let Some(rendered) = app.preview_cache.get(&cache_key) {
                true.hash(h);
                rendered.cols.hash(h);
                rendered.rows.hash(h);
                rendered.lines.len().hash(h);
            } else {
                false.hash(h);
            }
        }
        NoteBlock::Callout { body_blocks, .. } => {
            for child in body_blocks {
                hash_block_image_previews(child, app, theme, h);
            }
        }
        NoteBlock::Blockquote { blocks, .. } => {
            for child in blocks {
                hash_block_image_previews(child, app, theme, h);
            }
        }
        _ => {}
    }
}

pub(super) fn count_resolved_images(block: &NoteBlock) -> usize {
    match block {
        NoteBlock::ImageEmbed {
            resolved_path: Some(_),
            ..
        } => 1,
        NoteBlock::Callout { body_blocks, .. } => {
            body_blocks.iter().map(count_resolved_images).sum()
        }
        NoteBlock::Blockquote { blocks, .. } => blocks.iter().map(count_resolved_images).sum(),
        _ => 0,
    }
}

pub(super) fn is_top_level_plain_paragraph(block: &NoteBlock) -> bool {
    matches!(
        block,
        NoteBlock::Paragraph { spans, .. }
            if !(spans.len() == 1 && matches!(spans[0], InlineSpan::Math { display: true, .. }))
    )
}

pub(super) fn apply_selection_to_line(rl: &mut RenderedLine, theme: &Theme) {
    if !rl.preserve_bg_on_select {
        rl.bg_override = Some(theme.bg_selected);
    }
    match rl.select_kind {
        SelectLineKind::None => {}
        SelectLineKind::TaskFirstLine => {
            if let Some(first) = rl.line.spans.first_mut() {
                if let Some(prefix) = first.content.strip_suffix("  ") {
                    first.content = format!("{prefix}▸ ").into();
                }
            }
        }
        SelectLineKind::HtmlEmbedBody => {
            if let Some(first) = rl.line.spans.first_mut() {
                *first = Span::styled(
                    "▎ ",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                );
            }
        }
    }
}

pub(super) fn cached_canvas_note(
    detail: &NoteDetail,
    app: &AppState,
    ui: &UiState,
    theme: &Theme,
    width: usize,
) -> CachedCanvasNote {
    let key = NoteBaseCacheKey {
        data_gen: app.data_gen,
        rel_path: detail.summary.rel_path.clone(),
        mtime_ms: detail.summary.mtime_ms,
        is_bookmarked: detail.summary.is_bookmarked,
        blocks_len: detail.parsed.blocks.len(),
        raw_len: detail.raw_markdown.len(),
        images_len: detail.images.len(),
        width,
        page_width: ui.page_width,
        show_inline_hrefs: ui.show_inline_hrefs,
        inline_images: app.cfg.inline_images,
        preview_cache_len: app.preview_cache.len(),
        html_files_len: app.html_files.len(),
        cell_px: app.graphics_caps.cell_px,
        theme_key: (theme.bg_canvas, theme.fg_primary, theme.accent),
    };
    let mut cache = ui.canvas_lines_cache.borrow_mut();
    let frame = cache.bump_frame();
    if let Some(cached) = cache.get_note(&key, frame) {
        return cached;
    }

    #[cfg(test)]
    {
        cache.note_builds += 1;
    }
    let note = build_canvas_note_incremental(detail, app, ui, theme, width, &mut cache, frame);
    cache.insert_note(key, frame, note.clone());
    note
}

pub(super) struct SelectedParagraphPatch {
    pub(super) orig_start: usize,
    pub(super) orig_end: usize,
    pub(super) lines: Vec<RenderedLine>,
}

pub(super) struct CanvasViewLines<'a> {
    pub(super) base: &'a [RenderedLine],
    pub(super) patch: Option<SelectedParagraphPatch>,
}

impl<'a> CanvasViewLines<'a> {
    pub(super) fn total_lines(&self) -> usize {
        match &self.patch {
            Some(p) => self.base.len() - (p.orig_end - p.orig_start) + p.lines.len(),
            None => self.base.len(),
        }
    }

    pub(super) fn selected_range(&self, orig_range: (usize, usize)) -> (usize, usize) {
        match &self.patch {
            Some(p) if orig_range.0 < orig_range.1 => (p.orig_start, p.orig_start + p.lines.len()),
            _ => orig_range,
        }
    }

    pub(super) fn get(&self, idx: usize) -> Option<&RenderedLine> {
        let Some(p) = &self.patch else {
            return self.base.get(idx);
        };
        let patched_end = p.orig_start + p.lines.len();
        if idx < p.orig_start {
            self.base.get(idx)
        } else if idx < patched_end {
            p.lines.get(idx - p.orig_start)
        } else {
            let tail_offset = idx - patched_end;
            self.base.get(p.orig_end + tail_offset)
        }
    }
}
