use std::rc::Rc;

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::SidebarTab,
    ui::{
        app::{AppState, Focus, UiState},
        chrome::selection_offset,
        hitmap::{HitMap, HitTarget},
        render::{chrome_border, truncate_chrome},
    },
};

use super::tree::{build_sidebar_entries, cached_file_tree, tree_indent_levels, SidebarEntry};

pub fn draw(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState, hitmap: &mut HitMap) {
    let theme = &ui.theme;
    let focused = ui.focus == Focus::Sidebar;
    let ascii = ui.icons.is_ascii();
    let sidebar_bg = theme.sidebar_surface_bg();

    let inner = if theme.supports_tonal_surfaces() && !ascii {
        bitefoundry_tui_chrome::fill_surface(
            frame.buffer_mut(),
            area,
            Style::default().bg(sidebar_bg).fg(theme.fg),
        );
        Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height)
    } else {
        let outer = chrome_border(Block::default(), ascii)
            .borders(Borders::RIGHT)
            .border_style(theme.border_style(focused))
            .style(Style::default().bg(sidebar_bg).fg(theme.fg));
        let inner = outer.inner(area);
        frame.render_widget(outer, area);
        inner
    };
    hitmap.add(area, HitTarget::Pane(Focus::Sidebar));

    if inner.width < 6 || inner.height < 3 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);

    let tab_area = chunks[0];
    draw_tab_bar(frame, tab_area, ui, hitmap);

    let cached_files: Rc<Vec<SidebarEntry>>;
    let owned_entries: Vec<SidebarEntry>;
    let entries: &[SidebarEntry] = if ui.sidebar_tab == SidebarTab::Files {
        cached_files = cached_file_tree(app, ui);
        cached_files.as_slice()
    } else {
        owned_entries = build_sidebar_entries(app, ui);
        &owned_entries
    };

    draw_subheader(frame, tab_area, app, ui, entries.len(), focused);
    draw_entries_list(frame, chunks[1], app, ui, entries, focused, hitmap);
}

fn draw_tab_bar(frame: &mut Frame, tab_area: Rect, ui: &UiState, hitmap: &mut HitMap) {
    let theme = &ui.theme;
    let mut tab_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = tab_area.x;
    let tabs = SidebarTab::all();
    let full_width: usize = tabs.iter().map(|tab| tab.label().len() + 3).sum();
    let width = usize::from(tab_area.width);
    for tab in tabs {
        let active = ui.sidebar_tab == *tab;
        let full_label = if width >= full_width {
            format!(" {}{} ", tab.key_num(), tab.label())
        } else if width >= tabs.len() * 4 {
            format!(" {} ", tab.short_label())
        } else {
            format!(" {}", tab.short_label())
        };
        let style = if active {
            theme.brand_pill_style(true).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.fg_muted)
                .bg(theme.sidebar_surface_bg())
        };
        let w = full_label.chars().count() as u16;
        if cur_x + w <= tab_area.x + tab_area.width {
            hitmap.add_line(cur_x, tab_area.y, w, HitTarget::SidebarTab(*tab));
            cur_x += w;
        }
        tab_spans.push(Span::styled(full_label, style));
    }
    frame.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(theme.bg_sidebar)),
        Rect::new(tab_area.x, tab_area.y, tab_area.width, 1),
    );
}

fn draw_subheader(
    frame: &mut Frame,
    tab_area: Rect,
    app: &AppState,
    ui: &UiState,
    entries_len: usize,
    focused: bool,
) {
    let theme = &ui.theme;
    let sub_title = match ui.sidebar_tab {
        SidebarTab::Files => format!(" Files ({}) ", app.notes.len()),
        SidebarTab::Tags => match &ui.active_tag_filter {
            Some(t) => format!(" Tag #{t} (Esc clear) "),
            None => format!(" Tags ({entries_len}) "),
        },
        SidebarTab::Bookmarks => {
            let cnt = app.notes.iter().filter(|n| n.is_bookmarked).count();
            format!(" Bookmarks ({cnt}) ")
        }
        SidebarTab::Outline => {
            let cnt = app
                .active_note
                .as_ref()
                .map(|n| n.parsed.headings.len())
                .unwrap_or(0);
            format!(" Outline ({cnt}) ")
        }
        SidebarTab::Tasks => {
            let open = app.tasks.iter().filter(|t| !t.checked).count();
            format!(" Tasks ({open} open) ")
        }
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![Span::styled(
            truncate_chrome(&sub_title, tab_area.width as usize, ui.icons.is_ascii()),
            Style::default()
                .fg(if focused {
                    theme.accent
                } else {
                    theme.fg_muted
                })
                .add_modifier(Modifier::BOLD),
        )]))
        .style(Style::default().bg(theme.bg_sidebar)),
        Rect::new(tab_area.x, tab_area.y + 1, tab_area.width, 1),
    );
}

fn draw_entries_list(
    frame: &mut Frame,
    list_area: Rect,
    app: &AppState,
    ui: &mut UiState,
    entries: &[SidebarEntry],
    focused: bool,
    hitmap: &mut HitMap,
) {
    let visible = list_area.height as usize;
    let sel = ui.sidebar_selected.min(entries.len().saturating_sub(1));
    let max_offset = entries.len().saturating_sub(visible);
    let offset = if ui.sidebar_follow_selected {
        selection_offset(sel, visible, entries.len())
    } else {
        ui.sidebar_scroll.min(max_offset)
    };
    ui.sidebar_scroll = offset;

    let theme = &ui.theme;
    if entries.is_empty() {
        let empty_msg = match ui.sidebar_tab {
            SidebarTab::Files => "  No notes in vault.",
            SidebarTab::Tags => "  No #tags indexed.",
            SidebarTab::Bookmarks => "  No bookmarks (press b).",
            SidebarTab::Outline => "  No headings in note.",
            SidebarTab::Tasks => "  No checklist tasks.",
        };
        frame.render_widget(
            Paragraph::new(Span::styled(empty_msg, theme.muted_style()))
                .wrap(Wrap { trim: false })
                .style(Style::default().bg(theme.bg_sidebar)),
            list_area,
        );
        return;
    }

    let active_rel = app
        .active_note
        .as_ref()
        .map(|d| d.summary.rel_path.as_str())
        .unwrap_or("");

    for (i, entry) in entries.iter().skip(offset).take(visible).enumerate() {
        let idx = offset + i;
        let y = list_area.y + i as u16;
        let row_rect = Rect::new(list_area.x, y, list_area.width, 1);
        let is_sel = idx == sel;
        let is_active_note =
            matches!(entry, SidebarEntry::Note { rel_path, .. } if rel_path == active_rel);

        let bg = if is_sel && focused {
            theme.bg_selected
        } else if is_active_note {
            theme.bg_card
        } else {
            theme.bg_sidebar
        };

        let line = render_entry_line(
            entry,
            list_area.width as usize,
            ui,
            focused,
            is_sel,
            is_active_note,
        );
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(bg)),
            row_rect,
        );
        hitmap.add(row_rect, HitTarget::SidebarRow(idx));
        if matches!(entry, SidebarEntry::Task { .. }) {
            let chk_w = 4u16.min(row_rect.width);
            hitmap.add_line(
                row_rect.x,
                row_rect.y,
                chk_w,
                HitTarget::SidebarTaskCheckbox(idx),
            );
        }
    }
}

fn render_entry_line(
    entry: &SidebarEntry,
    w: usize,
    ui: &UiState,
    focused: bool,
    is_sel: bool,
    is_active_note: bool,
) -> Line<'static> {
    let theme = &ui.theme;
    match entry {
        SidebarEntry::Folder {
            name,
            depth,
            expanded,
            count,
            ..
        } => {
            let indent = "  ".repeat(tree_indent_levels(*depth, w));
            let arrow = if *expanded {
                ui.icons.folder_open
            } else {
                ui.icons.folder
            };
            let count_suffix = format!(" ({count})");
            let count_w = UnicodeWidthStr::width(count_suffix.as_str());
            let avail = w.saturating_sub(1 + indent.len() + 2 + count_w);
            Line::from(vec![
                Span::raw(format!(" {indent}")),
                Span::styled(format!("{arrow} "), Style::default().fg(theme.accent_soft)),
                Span::styled(
                    truncate_chrome(name, avail, ui.icons.is_ascii()),
                    Style::default()
                        .fg(theme.fg_secondary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(count_suffix, theme.subtle_style()),
            ])
        }
        SidebarEntry::Note {
            title,
            depth,
            is_bookmarked,
            ..
        } => render_note_entry_line(
            title,
            *depth,
            *is_bookmarked,
            w,
            ui,
            focused,
            is_sel,
            is_active_note,
        ),
        SidebarEntry::HtmlFile { title, depth, .. } => {
            let indent = "  ".repeat(tree_indent_levels(*depth, w));
            let marker = if is_sel && focused {
                ui.icons.chevron_right
            } else {
                " "
            };
            let html_icon = format!("{} ", ui.icons.comment);
            let avail = w.saturating_sub(indent.len() + 9);
            Line::from(vec![
                Span::styled(
                    marker.to_string(),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(indent),
                Span::styled(html_icon, Style::default().fg(theme.info)),
                Span::styled(
                    truncate_chrome(title, avail, ui.icons.is_ascii()),
                    Style::default()
                        .fg(theme.fg_primary)
                        .add_modifier(if is_sel && focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(" HTML", Style::default().fg(theme.info)),
            ])
        }
        SidebarEntry::TagHeader { tag, count } => {
            let suffix = format!("  {count} notes");
            let suffix_w = UnicodeWidthStr::width(suffix.as_str());
            let down = format!(" {} ", ui.icons.chevron_down);
            let prefix_w = UnicodeWidthStr::width(down.as_str());
            if prefix_w + 1 + suffix_w < w {
                let avail = w - prefix_w - 1 - suffix_w;
                Line::from(vec![
                    Span::styled(down, Style::default().fg(theme.accent)),
                    Span::styled(
                        format!("#{}", truncate_chrome(tag, avail, ui.icons.is_ascii())),
                        theme.tag_pill_style(),
                    ),
                    Span::styled(suffix, theme.muted_style()),
                ])
            } else {
                let full = format!("{down}#{tag}{suffix}");
                Line::from(Span::styled(
                    truncate_chrome(&full, w, ui.icons.is_ascii()),
                    theme.tag_pill_style(),
                ))
            }
        }
        SidebarEntry::Tag {
            tag,
            count,
            active_filter,
        } => {
            let count_suffix = format!(" ({count})");
            let count_w = UnicodeWidthStr::width(count_suffix.as_str());
            let avail = w.saturating_sub(4 + count_w);
            let filter_pfx = if *active_filter {
                format!(" {} ", ui.icons.chevron_right)
            } else {
                "   ".to_string()
            };
            Line::from(vec![
                Span::styled(
                    filter_pfx,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("#{}", truncate_chrome(tag, avail, ui.icons.is_ascii())),
                    if *active_filter {
                        theme.tag_pill_style().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.accent_soft)
                    },
                ),
                Span::styled(count_suffix, theme.muted_style()),
            ])
        }
        SidebarEntry::Heading { level, text, .. } => {
            let indent = " ".repeat((level.saturating_sub(1) as usize) * 2);
            let avail = w.saturating_sub(indent.len() + 5);
            Line::from(vec![
                Span::raw(format!(" {indent}")),
                Span::styled(
                    format!("H{level} "),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_chrome(text, avail, ui.icons.is_ascii()),
                    Style::default().fg(theme.fg_primary),
                ),
            ])
        }
        SidebarEntry::Task { text, checked, .. } => {
            let box_str = format!(
                "{} ",
                if *checked {
                    ui.icons.check_on
                } else {
                    ui.icons.check_off
                }
            );
            let avail = w.saturating_sub(UnicodeWidthStr::width(box_str.as_str()) + 3);
            Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    box_str,
                    Style::default().fg(if *checked {
                        theme.success
                    } else {
                        theme.accent
                    }),
                ),
                Span::styled(
                    truncate_chrome(text, avail, ui.icons.is_ascii()),
                    if *checked {
                        theme.muted_style().add_modifier(Modifier::CROSSED_OUT)
                    } else {
                        Style::default().fg(theme.fg_primary)
                    },
                ),
            ])
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_note_entry_line(
    title: &str,
    depth: usize,
    is_bookmarked: bool,
    w: usize,
    ui: &UiState,
    focused: bool,
    is_sel: bool,
    is_active_note: bool,
) -> Line<'static> {
    let theme = &ui.theme;
    let indent = "  ".repeat(tree_indent_levels(depth, w));
    let marker = if is_active_note {
        if ui.icons.is_ascii() {
            "|"
        } else {
            "▎"
        }
    } else if is_sel && focused {
        ui.icons.chevron_right
    } else {
        " "
    };
    let icon = if is_bookmarked {
        if ui.icons.is_ascii() {
            "* "
        } else {
            "★ "
        }
    } else if ui.icons.is_ascii() {
        "- "
    } else {
        "▪ "
    };
    let avail = w.saturating_sub(indent.len() + 4);
    Line::from(vec![
        Span::styled(
            marker.to_string(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(indent),
        Span::styled(
            icon.to_string(),
            Style::default().fg(if is_bookmarked {
                theme.warning
            } else if is_active_note {
                theme.accent
            } else {
                theme.fg_muted
            }),
        ),
        Span::styled(
            truncate_chrome(title, avail, ui.icons.is_ascii()),
            Style::default()
                .fg(if is_active_note {
                    theme.accent_soft
                } else {
                    theme.fg_primary
                })
                .add_modifier(if is_active_note || (is_sel && focused) {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ])
}
