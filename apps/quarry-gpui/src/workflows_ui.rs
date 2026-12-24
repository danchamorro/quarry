//! Thin GPUI modal dialogs for Phase 4B-2c workflows:
//! - Combine Files
//! - 4-mode Join Files (Left, Inner, Right, Full Outer) with open-tab `DocumentLease`s
//! - Inspect File & Recovery
//! - Temporary Storage & Sidecar Index Cache
//! - About Quarry

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::operations::{DialogAnchor, open_menu_dialog};
use gpui_kit::component::{
    ActiveTheme, Disableable, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};
use gpui_kit::{prelude::*, *};
use quarry_core::{
    CombineSchemaMode, Diagnostic, Encoding, HeaderMatchMode, HeaderMode, InspectionReport,
    InspectionStatus, JoinMode, JoinSource,
};
use quarry_workbench::{
    ADAPTIVE_MEMORY_BUDGET_BYTES, DelimiterMode, JoinAnalysisPreview, JoinEarlyPreview,
    JoinPreviewCell, JoinSideSource, MAX_CONFIGURABLE_AUTO_DISABLE_MB, ThemeAppearance,
    ThemePreference, WindowId, format_bytes, format_decimal_mb,
};

use crate::menus::encoding_from_label;
use crate::workbench::WorkbenchController;

#[derive(Clone)]
struct Choice {
    value: usize,
    title: SharedString,
}

impl SelectItem for Choice {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &usize {
        &self.value
    }
}

type ChoiceState = SelectState<SearchableVec<Choice>>;

fn make_select(
    labels: impl IntoIterator<Item = String>,
    selected: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ChoiceState> {
    let items: Vec<Choice> = labels
        .into_iter()
        .enumerate()
        .map(|(value, title)| Choice {
            value,
            title: title.into(),
        })
        .collect();
    let idx = selected.min(items.len().saturating_sub(1));
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::new(idx)),
            window,
            cx,
        )
    })
}

const DELIMITER_LABELS: [&str; 5] = [
    "Auto",
    "Comma (,)",
    "Tab (\\t)",
    "Pipe (|)",
    "Semicolon (;)",
];
const ENCODING_LABELS: [&str; 6] = [
    "Auto",
    "UTF-8",
    "UTF-16 LE",
    "UTF-16 BE",
    "Windows-1252",
    "ISO-8859-1",
];
const HEADER_MODE_LABELS: [&str; 3] = ["Auto", "First row is header", "No header row"];

fn delimiter_from_index(idx: usize) -> DelimiterMode {
    match idx {
        1 => DelimiterMode::Comma,
        2 => DelimiterMode::Tab,
        3 => DelimiterMode::Pipe,
        4 => DelimiterMode::Semicolon,
        _ => DelimiterMode::Auto,
    }
}

fn delimiter_to_index(mode: DelimiterMode) -> usize {
    match mode {
        DelimiterMode::Auto => 0,
        DelimiterMode::Comma => 1,
        DelimiterMode::Tab => 2,
        DelimiterMode::Pipe => 3,
        DelimiterMode::Semicolon => 4,
        // Listed only when a dialog starts with it, see `delimiter_labels`.
        DelimiterMode::Other(_) => DELIMITER_LABELS.len(),
    }
}

/// The named choices, plus `initial` when it is a delimiter without a name.
fn delimiter_labels(initial: DelimiterMode) -> Vec<String> {
    let mut labels = DELIMITER_LABELS.map(str::to_owned).to_vec();
    if let DelimiterMode::Other(byte) = initial {
        labels.push(format!(
            "Other ({})",
            quarry_workbench::delimiter_text(byte)
        ));
    }
    labels
}

fn header_mode_from_index(idx: usize) -> HeaderMode {
    match idx {
        1 => HeaderMode::FirstRow,
        2 => HeaderMode::NoHeader,
        _ => HeaderMode::Auto,
    }
}

fn header_mode_to_index(mode: HeaderMode) -> usize {
    match mode {
        HeaderMode::Auto => 0,
        HeaderMode::FirstRow => 1,
        HeaderMode::NoHeader => 2,
    }
}

fn encoding_to_index(encoding: Option<Encoding>) -> usize {
    match encoding {
        None => 0,
        Some(Encoding::Utf8) => 1,
        Some(Encoding::Utf16Le) => 2,
        Some(Encoding::Utf16Be) => 3,
        Some(Encoding::Windows1252) => 4,
        Some(Encoding::Latin1) => 5,
    }
}

// =============================================================================
// 1. Combine Files Dialog
// =============================================================================

const COMBINE_SCHEMA_LABELS: [&str; 2] = ["Strict (exact schema)", "Align by header (union)"];
const COMBINE_HEADER_MATCH_LABELS: [&str; 2] = ["Exact header match", "Trim & ignore case"];
const COMBINE_DEPTH_VALUES: [usize; 6] = [0, 1, 2, 4, 8, 16];
const COMBINE_DEPTH_LABELS: [&str; 6] = [
    "Current folder (0)",
    "1 subfolder",
    "2 subfolders",
    "4 subfolders",
    "8 subfolders",
    "Max (16 subfolders)",
];
const MAX_VISIBLE_COMBINE_PATHS: usize = 200;

fn combine_depth_to_index(depth: usize) -> usize {
    COMBINE_DEPTH_VALUES
        .iter()
        .position(|&d| d == depth)
        .unwrap_or(0)
}

fn combine_depth_from_index(idx: usize) -> usize {
    *COMBINE_DEPTH_VALUES.get(idx).unwrap_or(&0)
}

fn format_delimiter_badge(delimiter: u8) -> String {
    match delimiter {
        b',' => "comma (,)".to_owned(),
        b'\t' => "tab (\\t)".to_owned(),
        b'|' => "pipe (|)".to_owned(),
        b';' => "semicolon (;)".to_owned(),
        other => format!("0x{other:02x}"),
    }
}

struct CombineDialogState {
    controller: Entity<WorkbenchController>,
    delimiter: Entity<ChoiceState>,
    encoding: Entity<ChoiceState>,
    schema_mode: Entity<ChoiceState>,
    header_match: Entity<ChoiceState>,
    folder_depth: Entity<ChoiceState>,
    glob_input: Entity<InputState>,
    source_col_input: Entity<InputState>,
    file_page: Entity<usize>,
    _subs: Vec<Subscription>,
}

pub fn open_combine_dialog(
    controller: Entity<WorkbenchController>,
    on_open_output: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (
        init_delim,
        init_enc,
        init_schema,
        init_header_match,
        init_depth,
        init_glob,
        init_source_col,
    ) = {
        let c = controller.read(cx);
        let wf = c.combine();
        (
            delimiter_to_index(wf.delimiter),
            encoding_to_index(wf.encoding),
            usize::from(wf.schema_mode == CombineSchemaMode::AlignByHeader),
            usize::from(wf.header_match == HeaderMatchMode::Normalized),
            combine_depth_to_index(wf.folder_max_depth),
            wf.folder_glob.clone(),
            wf.source_file_column_name.clone(),
        )
    };
    let delimiter = make_select(DELIMITER_LABELS.map(str::to_owned), init_delim, window, cx);
    let encoding = make_select(ENCODING_LABELS.map(str::to_owned), init_enc, window, cx);
    let schema_mode = make_select(
        COMBINE_SCHEMA_LABELS.map(str::to_owned),
        init_schema,
        window,
        cx,
    );
    let header_match = make_select(
        COMBINE_HEADER_MATCH_LABELS.map(str::to_owned),
        init_header_match,
        window,
        cx,
    );
    let folder_depth = make_select(
        COMBINE_DEPTH_LABELS.map(str::to_owned),
        init_depth,
        window,
        cx,
    );
    let glob_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("*.csv")
            .default_value(init_glob)
    });
    let source_col_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("_source_file")
            .default_value(init_source_col)
    });
    let file_page = cx.new(|_| 0_usize);

    let state = cx.new(|cx| {
        let c1 = controller.clone();
        let c2 = controller.clone();
        let c3 = controller.clone();
        let c4 = controller.clone();
        let c5 = controller.clone();
        let c6 = controller.clone();
        let c7 = controller.clone();
        let delim_for_enc = delimiter.clone();
        let enc_for_delim = encoding.clone();
        let depth_for_glob = folder_depth.clone();
        let glob_for_depth = glob_input.clone();

        let subs = vec![
            cx.observe(&controller, |_, _, cx| cx.notify()),
            cx.observe(&file_page, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &delimiter,
                window,
                move |_, sel, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                    let d = delimiter_from_index(*sel.read(cx).selected_value().unwrap_or(&0));
                    let e =
                        encoding_from_label(*enc_for_delim.read(cx).selected_value().unwrap_or(&0));
                    let hdr = c1.read(cx).combine().has_header;
                    c1.update(cx, |c, cx| c.combine_set_options(d, hdr, e, cx));
                },
            ),
            cx.subscribe_in(
                &encoding,
                window,
                move |_, sel, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                    let d = delimiter_from_index(
                        *delim_for_enc.read(cx).selected_value().unwrap_or(&0),
                    );
                    let e = encoding_from_label(*sel.read(cx).selected_value().unwrap_or(&0));
                    let hdr = c2.read(cx).combine().has_header;
                    c2.update(cx, |c, cx| c.combine_set_options(d, hdr, e, cx));
                },
            ),
            cx.subscribe_in(
                &schema_mode,
                window,
                move |_, sel, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                    let mode = match *sel.read(cx).selected_value().unwrap_or(&0) {
                        1 => CombineSchemaMode::AlignByHeader,
                        _ => CombineSchemaMode::Strict,
                    };
                    c3.update(cx, |c, cx| c.combine_set_schema_mode(mode, cx));
                },
            ),
            cx.subscribe_in(
                &header_match,
                window,
                move |_, sel, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                    let mode = match *sel.read(cx).selected_value().unwrap_or(&0) {
                        1 => HeaderMatchMode::Normalized,
                        _ => HeaderMatchMode::Exact,
                    };
                    c4.update(cx, |c, cx| c.combine_set_header_match(mode, cx));
                },
            ),
            cx.subscribe_in(
                &folder_depth,
                window,
                move |_, sel, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                    let depth =
                        combine_depth_from_index(*sel.read(cx).selected_value().unwrap_or(&0));
                    let glob = glob_for_depth.read(cx).value().to_string();
                    c5.update(cx, |c, cx| c.combine_set_folder_query(glob, depth, cx));
                },
            ),
            cx.subscribe_in(
                &glob_input,
                window,
                move |_, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let glob = input.read(cx).value().to_string();
                        let depth = combine_depth_from_index(
                            *depth_for_glob.read(cx).selected_value().unwrap_or(&0),
                        );
                        c6.update(cx, |c, cx| c.combine_set_folder_query(glob, depth, cx));
                    }
                },
            ),
            cx.subscribe_in(
                &source_col_input,
                window,
                move |_, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let name = input.read(cx).value().to_string();
                        let enabled = c7.read(cx).combine().include_source_file;
                        c7.update(cx, |c, cx| {
                            c.combine_set_source_file_column(enabled, name, cx);
                        });
                    }
                },
            ),
        ];
        CombineDialogState {
            controller: controller.clone(),
            delimiter: delimiter.clone(),
            encoding: encoding.clone(),
            schema_mode: schema_mode.clone(),
            header_match: header_match.clone(),
            folder_depth: folder_depth.clone(),
            glob_input: glob_input.clone(),
            source_col_input: source_col_input.clone(),
            file_page: file_page.clone(),
            _subs: subs,
        }
    });

    let open_output_cb = std::rc::Rc::new(on_open_output);
    let on_closed = std::rc::Rc::new(on_closed);
    let dialog_open = Arc::new(AtomicBool::new(true));
    let anchor = DialogAnchor::new(cx);
    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let dialog_open_body = dialog_open.clone();
        let dialog_open_dest = dialog_open.clone();
        let dialog_open_close = dialog_open.clone();
        let state_body = state.clone();
        let controller_footer = controller.clone();
        let open_output = open_output_cb.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();
        let anchor_result = anchor.clone();
        let wf = controller.read(cx).combine();
        let busy = wf.busy();
        let has_files = wf.paths.len() >= 2;
        let can_choose_dest = !busy && wf.plan.is_some();
        let can_write =
            !busy && wf.plan.is_some() && wf.space.is_some() && wf.destination.is_some();
        let finished_path = wf.result.as_ref().map(|r| r.destination.clone());

        let c_check = controller_footer.clone();
        let c_dest = controller_footer.clone();
        let c_write = controller_footer.clone();
        let c_cancel = controller_footer.clone();

        dialog
            .title("Combine Files")
            .w(px(700.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let st = state_body.read(cx);
                let ctrl = st.controller.clone();
                let wf = ctrl.read(cx).combine();
                let paths = wf.paths.clone();
                let has_header = wf.has_header;
                let schema_is_align = wf.schema_mode == CombineSchemaMode::AlignByHeader;
                let include_source_file = wf.include_source_file;
                let frozen_expansion = wf.frozen_expansion.clone();
                let folder_root = frozen_expansion.as_ref().map(|g| g.root.clone());
                let problem_index = wf.problem_index;
                let expansion_report = wf.expansion_report.clone();
                let plan_drift = wf.plan.as_ref().map(|p| p.drift.clone());
                let plan_columns = wf.plan.as_ref().map(|p| p.columns);
                let plan_output_delim = wf.plan.as_ref().map(|p| p.delimiter);
                let busy = wf.busy();
                let message = wf.message.clone();
                let plan_summary = wf.plan.as_ref().map(|p| {
                    let mode_tag = if p.drift.reserialized {
                        "re-serialized"
                    } else {
                        "byte-preserving"
                    };
                    format!(
                        "{} files · {} columns · {} data rows · ~{} output ({})",
                        p.inputs.len(),
                        p.columns,
                        p.data_rows,
                        format_bytes(p.output_bytes),
                        mode_tag,
                    )
                });
                let dest_summary = wf.destination.as_ref().map(|d| {
                    let space_note = wf
                        .space
                        .as_ref()
                        .map(|s| format!(" ({} free)", format_bytes(s.available_bytes)))
                        .unwrap_or_else(|| " (checking disk space…)".into());
                    format!("Output: {}{}", d.display(), space_note)
                });
                let progress_text = if wf.is_expanding() {
                    Some("Expanding folder…".to_owned())
                } else {
                    wf.check_progress()
                        .map(|p| {
                            format!(
                                "Checking file {} of {}…",
                                (p.file_index + 1).min(p.files.max(1)),
                                p.files
                            )
                        })
                        .or_else(|| {
                            wf.write_progress().map(|p| {
                                format!(
                                    "Combining file {} of {}…",
                                    (p.file_index + 1).min(p.files.max(1)),
                                    p.files
                                )
                            })
                        })
                };
                let result_text = wf.result.as_ref().map(|r| {
                    format!(
                        "Combined {} rows ({}) to {}",
                        r.data_rows,
                        format_bytes(r.bytes_written),
                        r.destination.display()
                    )
                });

                let c_add = ctrl.clone();
                let c_add_folder = ctrl.clone();
                let c_sort = ctrl.clone();
                let c_clear = ctrl.clone();
                let c_hdr = ctrl.clone();
                let c_src = ctrl.clone();
                let delim_ent = st.delimiter.clone();
                let enc_ent = st.encoding.clone();
                let schema_ent = st.schema_mode.clone();
                let header_match_ent = st.header_match.clone();
                let depth_ent = st.folder_depth.clone();
                let glob_ent = st.glob_input.clone();
                let glob_for_folder = st.glob_input.clone();
                let depth_for_folder = st.folder_depth.clone();
                let src_input_ent = st.source_col_input.clone();
                let src_input_for_chk = st.source_col_input.clone();
                let file_page_ent = st.file_page.clone();

                let total_pages = paths.len().div_ceil(MAX_VISIBLE_COMBINE_PATHS).max(1);
                let current_page = (*file_page_ent.read(cx)).min(total_pages - 1);
                let page_start = current_page * MAX_VISIBLE_COMBINE_PATHS;
                let page_end = (page_start + MAX_VISIBLE_COMBINE_PATHS).min(paths.len());
                let visible_paths = &paths[page_start..page_end];
                let problem_page = problem_index
                    .filter(|&idx| idx < paths.len())
                    .map(|idx| idx / MAX_VISIBLE_COMBINE_PATHS)
                    .filter(|&p| p != current_page);
                let dialog_open_files = dialog_open_body.clone();
                let dialog_open_folder = dialog_open_body.clone();
                let can_clear = !paths.is_empty()
                    || frozen_expansion.is_some()
                    || expansion_report.is_some();

                let body = div()
                    .id("combine-dialog-scroll")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_h(px(460.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if schema_is_align {
                                        "Align by header combines files with drifted columns or delimiters into union order."
                                    } else {
                                        "Strict mode preserves raw bytes across matching headers and columns."
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("combine-add-files")
                                            .label("+ Add Files…")
                                            .small()
                                            .disabled(busy)
                                            .on_click(move |_, _, cx| {
                                                let sel = cx.prompt_for_paths(PathPromptOptions {
                                                    files: true,
                                                    directories: false,
                                                    multiple: true,
                                                    prompt: Some("Select files to combine".into()),
                                                });
                                                let c_add = c_add.clone();
                                                let dialog_open_files = dialog_open_files.clone();
                                                cx.spawn(async move |cx| {
                                                    if let Ok(Ok(Some(chosen))) = sel.await
                                                        && dialog_open_files
                                                            .load(AtomicOrdering::Acquire)
                                                    {
                                                        cx.update(|cx| {
                                                            c_add.update(cx, |c, cx| {
                                                                c.combine_add_paths(chosen, cx);
                                                            });
                                                        });
                                                    }
                                                })
                                                .detach();
                                            }),
                                    )
                                    .child(
                                        Button::new("combine-add-folder")
                                            .label("+ Add Folder…")
                                            .small()
                                            .disabled(busy)
                                            .on_click(move |_, _, cx| {
                                                let glob = glob_for_folder.read(cx).value().to_string();
                                                let depth = combine_depth_from_index(
                                                    *depth_for_folder
                                                        .read(cx)
                                                        .selected_value()
                                                        .unwrap_or(&0),
                                                );
                                                let sel = cx.prompt_for_paths(PathPromptOptions {
                                                    files: false,
                                                    directories: true,
                                                    multiple: false,
                                                    prompt: Some(
                                                        "Select folder to expand for combining"
                                                            .into(),
                                                    ),
                                                });
                                                let c_add_folder = c_add_folder.clone();
                                                let dialog_open_folder =
                                                    dialog_open_folder.clone();
                                                cx.spawn(async move |cx| {
                                                    if let Ok(Ok(Some(chosen))) = sel.await
                                                        && dialog_open_folder
                                                            .load(AtomicOrdering::Acquire)
                                                        && let Some(dir) = chosen.into_iter().next()
                                                    {
                                                        cx.update(|cx| {
                                                            c_add_folder.update(cx, |c, cx| {
                                                                c.combine_expand_folder(
                                                                    dir, glob, depth, cx,
                                                                );
                                                            });
                                                        });
                                                    }
                                                })
                                                .detach();
                                            }),
                                    )
                                    .child(
                                        Button::new("combine-sort-natural")
                                            .label("Sort Naturally")
                                            .ghost()
                                            .small()
                                            .disabled(busy || paths.len() < 2)
                                            .on_click(move |_, _, cx| {
                                                c_sort.update(cx, |c, cx| {
                                                    c.combine_sort_naturally(cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("combine-clear-paths")
                                            .label("Clear")
                                            .ghost()
                                            .small()
                                            .disabled(busy || !can_clear)
                                            .on_click(move |_, _, cx| {
                                                c_clear.update(cx, |c, cx| {
                                                    c.combine_clear_paths(cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Folder glob:"),
                            )
                            .child(
                                div().w(px(140.)).child(
                                    Input::new(&glob_ent)
                                        .small()
                                        .aria_label("Folder glob pattern")
                                        .disabled(busy),
                                ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Recursion:"),
                            )
                            .child(
                                div().w(px(165.)).child(
                                    Select::new(&depth_ent)
                                        .id("combine-depth-select")
                                        .small()
                                        .accessibility_label("Folder recursion depth")
                                        .disabled(busy),
                                ),
                            )
                            .when_some(frozen_expansion.clone(), |el, guard| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!(
                                            "Root: {} ({}, depth {})",
                                            guard
                                                .root
                                                .file_name()
                                                .unwrap_or(guard.root.as_os_str())
                                                .to_string_lossy(),
                                            guard.glob,
                                            guard.max_depth
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("combine-file-list")
                            .role(Role::List)
                            .aria_label("Selected files to combine")
                            .flex()
                            .flex_col()
                            .gap_1()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded(px(4.))
                            .p_2()
                            .min_h(px(68.))
                            .max_h(px(150.))
                            .overflow_y_scroll()
                            .when(paths.is_empty(), |list| {
                                list.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child("No files added yet."),
                                )
                            })
                            .children(visible_paths.iter().enumerate().map(|(offset, path)| {
                                let ix = page_start + offset;
                                let c_up = ctrl.clone();
                                let c_dn = ctrl.clone();
                                let c_rm = ctrl.clone();
                                let total = paths.len();
                                let display_name = folder_root
                                    .as_deref()
                                    .and_then(|root| path.strip_prefix(root).ok())
                                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                                    .unwrap_or_else(|| {
                                        path.file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy()
                                            .into_owned()
                                    });
                                let label = format!("{}. {}", ix + 1, display_name);
                                div()
                                    .id(("combine-file-row", ix))
                                    .role(Role::ListItem)
                                    .aria_label(label.clone())
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().flex_1().truncate().text_size(px(12.)).child(label))
                                    .child(
                                        Button::new(("combine-up", ix))
                                            .label("↑")
                                            .accessibility_label(format!("Move {display_name} up"))
                                            .ghost()
                                            .xsmall()
                                            .disabled(busy || ix == 0)
                                            .on_click(move |_, _, cx| {
                                                c_up.update(cx, |c, cx| {
                                                    c.combine_move_path(ix, ix - 1, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new(("combine-dn", ix))
                                            .label("↓")
                                            .accessibility_label(format!(
                                                "Move {display_name} down"
                                            ))
                                            .ghost()
                                            .xsmall()
                                            .disabled(busy || ix + 1 >= total)
                                            .on_click(move |_, _, cx| {
                                                c_dn.update(cx, |c, cx| {
                                                    c.combine_move_path(ix, ix + 1, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new(("combine-rm", ix))
                                            .label("×")
                                            .accessibility_label(format!("Remove {display_name}"))
                                            .ghost()
                                            .xsmall()
                                            .disabled(busy)
                                            .on_click(move |_, _, cx| {
                                                c_rm.update(cx, |c, cx| {
                                                    c.combine_remove_path(ix, cx);
                                                });
                                            }),
                                    )
                            }))
                            .when(total_pages > 1, |list| {
                                let page_prev = file_page_ent.clone();
                                let page_next = file_page_ent.clone();
                                let page_prob = file_page_ent.clone();
                                list.child(
                                    div()
                                        .id("combine-file-list-pagination")
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .pt_1()
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!(
                                                    "Showing {}–{} of {} files (page {} of {})",
                                                    page_start + 1,
                                                    page_end,
                                                    paths.len(),
                                                    current_page + 1,
                                                    total_pages
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .when_some(problem_page, |bar, target_page| {
                                                    let page_prob = page_prob.clone();
                                                    bar.child(
                                                        Button::new("combine-page-problem")
                                                            .label("Jump to Problem")
                                                            .ghost()
                                                            .xsmall()
                                                            .on_click(move |_, _, cx| {
                                                                page_prob.update(cx, |p, cx| {
                                                                    *p = target_page;
                                                                    cx.notify();
                                                                });
                                                            }),
                                                    )
                                                })
                                                .child(
                                                    Button::new("combine-page-prev")
                                                        .label("Prev")
                                                        .ghost()
                                                        .xsmall()
                                                        .disabled(current_page == 0)
                                                        .on_click(move |_, _, cx| {
                                                            page_prev.update(cx, |p, cx| {
                                                                *p = current_page.saturating_sub(1);
                                                                cx.notify();
                                                            });
                                                        }),
                                                )
                                                .child(
                                                    Button::new("combine-page-next")
                                                        .label("Next")
                                                        .ghost()
                                                        .xsmall()
                                                        .disabled(current_page + 1 >= total_pages)
                                                        .on_click(move |_, _, cx| {
                                                            page_next.update(cx, |p, cx| {
                                                                *p = (current_page + 1)
                                                                    .min(total_pages - 1);
                                                                cx.notify();
                                                            });
                                                        }),
                                                ),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().w(px(210.)).child(
                                    Select::new(&schema_ent)
                                        .id("combine-schema-select")
                                        .small()
                                        .accessibility_label("Schema mode")
                                        .disabled(busy),
                                ),
                            )
                            .when(schema_is_align, |row| {
                                row.child(
                                    div().w(px(180.)).child(
                                        Select::new(&header_match_ent)
                                            .id("combine-header-match-select")
                                            .small()
                                            .accessibility_label("Header matching mode")
                                            .disabled(busy),
                                    ),
                                )
                            })
                            .child(
                                Checkbox::new("combine-has-header")
                                    .label(if schema_is_align {
                                        "First row is header (required)"
                                    } else {
                                        "First row is header"
                                    })
                                    .checked(has_header || schema_is_align)
                                    .disabled(busy || schema_is_align)
                                    .on_click(move |checked, _, cx| {
                                        let d = c_hdr.read(cx).combine().delimiter;
                                        let e = c_hdr.read(cx).combine().encoding;
                                        c_hdr.update(cx, |c, cx| {
                                            c.combine_set_options(d, *checked, e, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().w(px(140.)).child(
                                    Select::new(&delim_ent)
                                        .id("combine-delimiter-select")
                                        .small()
                                        .accessibility_label("Field delimiter")
                                        .disabled(busy),
                                ),
                            )
                            .child(
                                div().w(px(145.)).child(
                                    Select::new(&enc_ent)
                                        .id("combine-encoding-select")
                                        .small()
                                        .accessibility_label("Character encoding")
                                        .disabled(busy),
                                ),
                            )
                            .child(
                                Checkbox::new("combine-source-file-toggle")
                                    .label("Add source column:")
                                    .checked(include_source_file)
                                    .disabled(busy)
                                    .on_click(move |checked, _, cx| {
                                        let name = src_input_for_chk.read(cx).value().to_string();
                                        c_src.update(cx, |c, cx| {
                                            c.combine_set_source_file_column(*checked, name, cx);
                                        });
                                    }),
                            )
                            .child(
                                div().w(px(150.)).child(
                                    Input::new(&src_input_ent)
                                        .small()
                                        .aria_label("Source file column name")
                                        .disabled(busy || !include_source_file),
                                ),
                            ),
                    )
                    .when_some(
                        expansion_report.filter(|r| r.total_exclusions > 0),
                        |el, report| {
                            let mut counts = Vec::new();
                            if report.compressed_excluded > 0 {
                                counts.push(format!("{} compressed", report.compressed_excluded));
                            }
                            if report.apple_double_skipped > 0 {
                                counts.push(format!("{} AppleDouble", report.apple_double_skipped));
                            }
                            if report.dotfiles_skipped > 0 {
                                counts.push(format!("{} dotfiles", report.dotfiles_skipped));
                            }
                            if report.symlink_dirs_skipped > 0 {
                                counts.push(format!(
                                    "{} symlink dirs",
                                    report.symlink_dirs_skipped
                                ));
                            }
                            let summary = if counts.is_empty() {
                                format!(
                                    "Excluded {} item(s) during folder expansion:",
                                    report.total_exclusions
                                )
                            } else {
                                format!(
                                    "Excluded {} item(s) during folder expansion ({}):",
                                    report.total_exclusions,
                                    counts.join(", ")
                                )
                            };
                            let extra_exclusions =
                                report.total_exclusions.saturating_sub(report.exclusions.len());
                            el.child(
                                div()
                                    .id("combine-exclusions-region")
                                    .role(Role::Region)
                                    .aria_label("Folder expansion exclusions")
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .rounded(px(4.))
                                    .p_2()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(summary),
                                    )
                                    .child(
                                        div()
                                            .id("combine-exclusions-list")
                                            .role(Role::List)
                                            .aria_label("Excluded entries")
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .max_h(px(90.))
                                            .overflow_y_scroll()
                                            .children(report.exclusions.iter().enumerate().map(
                                                |(ix, item)| {
                                                    let row_text = format!(
                                                        "{} — {}",
                                                        item.relative_path, item.detail
                                                    );
                                                    div()
                                                        .id(("combine-exclusion-item", ix))
                                                        .role(Role::ListItem)
                                                        .aria_label(row_text.clone())
                                                        .text_size(px(11.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(row_text)
                                                },
                                            ))
                                            .when(extra_exclusions > 0, |list| {
                                                let more = format!(
                                                    "… and {extra_exclusions} more excluded entries"
                                                );
                                                list.child(
                                                    div()
                                                        .id("combine-exclusions-more")
                                                        .role(Role::ListItem)
                                                        .aria_label(more.clone())
                                                        .text_size(px(11.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(more),
                                                )
                                            }),
                                    ),
                            )
                        },
                    )
                    .when_some(progress_text, |el, text| {
                        el.child(
                            div()
                                .id("combine-progress")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(text),
                        )
                    })
                    .when_some(plan_summary, |el, summary| {
                        el.child(
                            div()
                                .id("combine-plan-summary")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(summary),
                        )
                    })
                    .when_some(
                        plan_drift.filter(|d| {
                            schema_is_align
                                || d.source_file_column.is_some()
                                || d.files_with_drift > 0
                        }),
                        |el, drift| {
                            let total_cols = plan_columns.unwrap_or_else(|| {
                                drift.union_headers.len()
                                    + usize::from(drift.source_file_column.is_some())
                            });
                            let schema_heading = if drift.union_headers.is_empty() {
                                match drift.source_file_column.as_deref() {
                                    Some(sc) => {
                                        let data_cols = total_cols.saturating_sub(1);
                                        format!(
                                            "Schema report — {total_cols} output columns ({data_cols} headerless data columns + appended source column \"{sc}\")"
                                        )
                                    }
                                    None => {
                                        format!("Schema report — {total_cols} output columns")
                                    }
                                }
                            } else {
                                let mut all_cols = drift.union_headers.clone();
                                if let Some(ref sc) = drift.source_file_column {
                                    all_cols.push(sc.clone());
                                }
                                let cols_preview =
                                    if all_cols.len() <= 12 && all_cols.len() >= total_cols {
                                        all_cols.join(", ")
                                    } else {
                                        let shown = all_cols.len().min(12);
                                        format!(
                                            "{}, … (+{} more)",
                                            all_cols[..shown].join(", "),
                                            total_cols.saturating_sub(shown)
                                        )
                                    };
                                format!(
                                    "Schema report — {total_cols} output columns: {cols_preview}"
                                )
                            };
                            let mut notes = Vec::new();
                            if drift.mixed_delimiters {
                                notes.push("Mixed delimiters will be re-serialized.".to_owned());
                            }
                            if drift.source_file_column.is_some()
                                && drift.source_file_uses_relative_paths
                            {
                                notes.push(
                                    "Source column uses relative paths due to duplicate filenames."
                                        .to_owned(),
                                );
                            }
                            if schema_is_align && drift.files_with_drift == 0 {
                                notes.push("All files match the union header order.".to_owned());
                            }
                            let out_delim = plan_output_delim.unwrap_or(b',');

                            el.child(
                                div()
                                    .id("combine-drift-region")
                                    .role(Role::Region)
                                    .aria_label("Combine schema drift report")
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .rounded(px(4.))
                                    .p_2()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(schema_heading),
                                    )
                                    .children(notes.into_iter().map(|note| {
                                        div()
                                            .text_size(px(11.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(note)
                                    }))
                                    .when(!drift.entries.is_empty(), |box_el| {
                                        box_el.child(
                                            div()
                                                .id("combine-drift-list")
                                                .role(Role::List)
                                                .aria_label("Schema drift by file")
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .max_h(px(120.))
                                                .overflow_y_scroll()
                                                .children(drift.entries.iter().enumerate().map(
                                                    |(ix, entry)| {
                                                        let mut parts = Vec::new();
                                                        if !entry.added_columns.is_empty() {
                                                            parts.push(format!(
                                                                "added: {}",
                                                                entry.added_columns.join(", ")
                                                            ));
                                                        }
                                                        if !entry.missing_columns.is_empty() {
                                                            parts.push(format!(
                                                                "missing: {}",
                                                                entry.missing_columns.join(", ")
                                                            ));
                                                        }
                                                        if entry.reordered {
                                                            parts.push("reordered".to_owned());
                                                        }
                                                        if !entry.normalized_mappings.is_empty()
                                                            || entry.truncated_normalized_mappings
                                                                > 0
                                                        {
                                                            let mut maps: Vec<String> = entry
                                                                .normalized_mappings
                                                                .iter()
                                                                .map(|m| {
                                                                    format!(
                                                                        "\"{}\" → \"{}\"",
                                                                        m.input_header, m.mapped_to
                                                                    )
                                                                })
                                                                .collect();
                                                            if entry.truncated_normalized_mappings
                                                                > 0
                                                            {
                                                                maps.push(format!(
                                                                    "… (+{} more)",
                                                                    entry
                                                                        .truncated_normalized_mappings
                                                                ));
                                                            }
                                                            parts.push(format!(
                                                                "matched: {}",
                                                                maps.join(", ")
                                                            ));
                                                        }
                                                        if entry.delimiter != out_delim {
                                                            parts.push(format!(
                                                                "delimiter: {}",
                                                                format_delimiter_badge(
                                                                    entry.delimiter
                                                                )
                                                            ));
                                                        }
                                                        let line = format!(
                                                            "{}: {}",
                                                            entry.display_name,
                                                            parts.join(" · ")
                                                        );
                                                        div()
                                                            .id(("combine-drift-item", ix))
                                                            .role(Role::ListItem)
                                                            .aria_label(line.clone())
                                                            .text_size(px(11.))
                                                            .text_color(
                                                                cx.theme().muted_foreground,
                                                            )
                                                            .child(line)
                                                    },
                                                ))
                                                .when(drift.truncated_entries > 0, |list| {
                                                    let more = format!(
                                                        "… and {} more files with schema drift",
                                                        drift.truncated_entries
                                                    );
                                                    list.child(
                                                        div()
                                                            .id("combine-drift-more")
                                                            .role(Role::ListItem)
                                                            .aria_label(more.clone())
                                                            .text_size(px(11.))
                                                            .text_color(
                                                                cx.theme().muted_foreground,
                                                            )
                                                            .child(more),
                                                    )
                                                }),
                                        )
                                    }),
                            )
                        },
                    )
                    .when_some(dest_summary, |el, summary| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(summary),
                        )
                    })
                    .when_some(result_text, |el, text| {
                        el.child(
                            div()
                                .id("combine-result")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(text),
                        )
                    })
                    .when_some(message, |el, msg| {
                        el.child(
                            div()
                                .id("combine-message")
                                .role(Role::Alert)
                                .text_size(px(12.))
                                .text_color(cx.theme().danger)
                                .child(msg),
                        )
                    });
                content.child(body)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(busy, |f| {
                        f.child(
                            Button::new("combine-cancel-job")
                                .label("Cancel Job")
                                .danger()
                                .small()
                                .on_click(move |_, _, cx| {
                                    c_cancel.update(cx, |c, cx| c.combine_cancel(cx));
                                }),
                        )
                    })
                    .child(anchor_el.element())
                    .child(
                        Button::new("combine-close")
                            .label("Close")
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    )
                    .child(
                        Button::new("combine-check")
                            .label("Check Files")
                            .small()
                            .disabled(busy || !has_files)
                            .on_click(move |_, _, cx| {
                                c_check.update(cx, |c, cx| c.combine_start_check(cx));
                            }),
                    )
                    .child(
                        Button::new("combine-choose-dest")
                            .label("Choose Output…")
                            .small()
                            .disabled(!can_choose_dest)
                            .on_click(move |_, _, cx| {
                                let wf = c_dest.read(cx).combine();
                                let default_dir = wf
                                    .folder_root()
                                    .and_then(|r| r.parent())
                                    .filter(|p| !p.as_os_str().is_empty())
                                    .or_else(|| {
                                        wf.paths.first().and_then(|p| p.parent())
                                    })
                                    .unwrap_or_else(|| std::path::Path::new("."))
                                    .to_path_buf();
                                let sel =
                                    cx.prompt_for_new_path(&default_dir, Some("combined.csv"));
                                let c_dest = c_dest.clone();
                                let dialog_open_dest = dialog_open_dest.clone();
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = sel.await
                                        && dialog_open_dest.load(AtomicOrdering::Acquire)
                                    {
                                        cx.update(|cx| {
                                            c_dest.update(cx, |c, cx| {
                                                c.combine_prepare_destination(path, cx);
                                            });
                                        });
                                    }
                                })
                                .detach();
                            }),
                    )
                    .child(
                        Button::new("combine-run")
                            .label("Combine")
                            .primary()
                            .small()
                            .disabled(!can_write)
                            .on_click(move |_, _, cx| {
                                c_write.update(cx, |c, cx| c.combine_start_write(cx));
                            }),
                    )
                    .when_some(finished_path, |f, out_path| {
                        let open_output = open_output.clone();
                        f.child(
                            Button::new("combine-open-result")
                                .label("Open Combined File")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    anchor_result.cancel(window, cx);
                                    open_output(out_path.clone(), window, cx);
                                }),
                        )
                    }),
            )
            .on_close(move |_, window, cx| {
                dialog_open_close.store(false, AtomicOrdering::Release);
                on_closed(window, cx);
            })
    });
}

// =============================================================================
// 2. 4-mode Join Files Dialog (Left / Inner / Right / Full Outer)
// =============================================================================

const JOIN_MODES: [(JoinMode, &str); 4] = [
    (JoinMode::Left, "Left"),
    (JoinMode::Inner, "Inner"),
    (JoinMode::Right, "Right"),
    (JoinMode::Full, "Full Outer"),
];

#[derive(Default)]
struct JoinColumnPickers {
    columns: Vec<String>,
    rows: Vec<(Entity<ChoiceState>, Subscription)>,
}

struct JoinDialogState {
    sides: [JoinColumnPickers; 2],
    preview_col_page: usize,
    preview_table_scroll: ScrollHandle,
    _observer: Subscription,
}

impl JoinDialogState {
    fn sync_columns(
        &mut self,
        controller: &Entity<WorkbenchController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = controller.read(cx).join().keys.clone();
        let mut columns_changed = false;
        for (side, pickers) in self.sides.iter_mut().enumerate() {
            let columns = controller.read(cx).join().headers[side]
                .as_ref()
                .map_or(&[][..], |header| header.columns.as_slice());
            if columns != pickers.columns {
                pickers.columns = columns.to_vec();
                pickers.rows.clear();
                columns_changed = true;
            }
            pickers.rows.truncate(keys.len());
            for (row, pair) in keys.iter().enumerate() {
                let column = pair[side];
                if let Some((select, _)) = pickers.rows.get(row) {
                    let selected = (column < pickers.columns.len()).then_some(&column);
                    if select.read(cx).selected_value() != selected {
                        select.update(cx, |s, cx| s.set_selected_value(&column, window, cx));
                    }
                    continue;
                }
                let choices: Vec<Choice> = pickers
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, name)| Choice {
                        value: i,
                        title: if name.is_empty() {
                            format!("Column {}", i + 1)
                        } else {
                            format!("{}: {name}", i + 1)
                        }
                        .into(),
                    })
                    .collect();
                let index = (column < pickers.columns.len()).then(|| IndexPath::new(column));
                let select = cx.new(|cx| {
                    SelectState::new(SearchableVec::new(choices), index, window, cx)
                        .searchable(true)
                });
                let controller = controller.clone();
                let subscription = cx.subscribe(&select, move |_, _, event, cx| {
                    if let SelectEvent::Confirm(Some(column)) = event {
                        controller
                            .update(cx, |c, cx| c.join_set_key_column(row, side, *column, cx));
                    }
                });
                pickers.rows.push((select, subscription));
            }
        }
        if columns_changed {
            self.preview_col_page = 0;
            self.preview_table_scroll.set_offset(point(px(0.), px(0.)));
        } else {
            let included_cols = controller
                .read(cx)
                .join()
                .output_columns
                .iter()
                .filter(|col| col.included)
                .count();
            let max_page = included_cols
                .div_ceil(JOIN_PREVIEW_COL_PAGE_SIZE)
                .saturating_sub(1);
            if self.preview_col_page > max_page {
                self.preview_col_page = max_page;
                self.preview_table_scroll.set_offset(point(px(0.), px(0.)));
            }
        }
    }
}

const JOIN_PREVIEW_COL_PAGE_SIZE: usize = 64;

fn format_ui_count(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn render_join_preview_table(
    scroll_id: &'static str,
    headers: &[String],
    rows: &[Vec<JoinPreviewCell>],
    empty_message: &str,
    dialog_state: Entity<JoinDialogState>,
    cx: &App,
) -> impl IntoElement {
    let total_cols = headers.len();
    let page_count = total_cols.div_ceil(JOIN_PREVIEW_COL_PAGE_SIZE).max(1);
    let page = dialog_state.read(cx).preview_col_page.min(page_count - 1);
    let col_start = page * JOIN_PREVIEW_COL_PAGE_SIZE;
    let col_end = (col_start + JOIN_PREVIEW_COL_PAGE_SIZE).min(total_cols);
    let visible_cols = col_end.saturating_sub(col_start);

    let mut col_widths: Vec<f32> = Vec::with_capacity(visible_cols);
    for (col_ix, header) in headers
        .iter()
        .enumerate()
        .skip(col_start)
        .take(visible_cols)
    {
        let mut max_chars = header.chars().count();
        for row in rows {
            if let Some(JoinPreviewCell::Value(cell)) = row.get(col_ix) {
                max_chars = max_chars.max(cell.chars().count().min(32));
            }
        }
        let width = ((max_chars as f32) * 7.5 + 24.0).clamp(96.0, 210.0);
        col_widths.push(width);
    }
    let total_width: f32 = col_widths.iter().sum();
    let wide = total_width > 660.0 || page_count > 1;
    let header_bg = cx.theme().secondary;
    let border_col = cx.theme().border;
    let row_border = cx.theme().table_row_border;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let mono = cx.theme().mono_font_family.clone();

    let header_row = div()
        .id((scroll_id, 0usize))
        .flex()
        .items_center()
        .bg(header_bg)
        .border_b_1()
        .border_color(border_col)
        .children((0..visible_cols).map(|offset| {
            let col_ix = col_start + offset;
            let title = headers[col_ix].clone();
            div()
                .id(("join-preview-hdr", col_ix))
                .aria_label(title.clone())
                .test_support()
                .w(px(col_widths[offset]))
                .flex_shrink_0()
                .px_2()
                .py_1()
                .border_r_1()
                .border_color(row_border)
                .truncate()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(title)
        }));

    let body_rows: Vec<AnyElement> = if rows.is_empty() {
        vec![
            div()
                .px_2()
                .py_2()
                .text_size(px(11.))
                .text_color(muted)
                .child(empty_message.to_owned())
                .into_any_element(),
        ]
    } else {
        rows.iter()
            .enumerate()
            .map(|(row_ix, row)| {
                let row_label = (0..visible_cols)
                    .map(|offset| {
                        let col_ix = col_start + offset;
                        match row.get(col_ix) {
                            Some(JoinPreviewCell::Value(val)) => {
                                format!("{}: {val}", headers[col_ix])
                            }
                            Some(JoinPreviewCell::Empty) => {
                                format!("{}: (empty)", headers[col_ix])
                            }
                            Some(JoinPreviewCell::Omitted) | None => {
                                format!("{}: (omitted in preview)", headers[col_ix])
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                div()
                    .id((scroll_id, row_ix + 1))
                    .role(Role::ListItem)
                    .aria_label(format!("Row {}: {row_label}", row_ix + 1))
                    .test_support()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(row_border)
                    .when(row_ix % 2 == 1, |el| el.bg(header_bg.opacity(0.35)))
                    .children((0..visible_cols).map(|offset| {
                        let col_ix = col_start + offset;
                        let (display_text, is_muted) = match row.get(col_ix) {
                            Some(JoinPreviewCell::Value(val)) => (val.clone(), false),
                            Some(JoinPreviewCell::Empty) => ("—".to_owned(), true),
                            Some(JoinPreviewCell::Omitted) | None => ("…".to_owned(), true),
                        };
                        div()
                            .w(px(col_widths[offset]))
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .border_r_1()
                            .border_color(row_border)
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(if is_muted { muted } else { fg })
                            .child(display_text)
                    }))
                    .into_any_element()
            })
            .collect()
    };

    let state_prev = dialog_state.clone();
    let state_next = dialog_state.clone();
    let table_scroll = dialog_state.read(cx).preview_table_scroll.clone();
    let hint_text = if page_count > 1 {
        format!(
            "Columns {}–{} of {} · scroll horizontally or page columns",
            col_start + 1,
            col_end,
            total_cols
        )
    } else {
        format!("{total_cols} output columns · scroll horizontally to inspect all columns")
    };

    div()
        .flex()
        .flex_col()
        .gap_1()
        .when(wide, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_size(px(11.)).text_color(muted).child(hint_text))
                    .when(page_count > 1, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("join-preview-cols-prev")
                                        .label("‹ Prev cols")
                                        .ghost()
                                        .xsmall()
                                        .disabled(page == 0)
                                        .on_click(move |_, _, cx| {
                                            state_prev.update(cx, |s, cx| {
                                                s.preview_col_page = page.saturating_sub(1);
                                                s.preview_table_scroll
                                                    .set_offset(point(px(0.), px(0.)));
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("join-preview-cols-next")
                                        .label("Next cols ›")
                                        .ghost()
                                        .xsmall()
                                        .disabled(page + 1 >= page_count)
                                        .on_click(move |_, _, cx| {
                                            state_next.update(cx, |s, cx| {
                                                s.preview_col_page = (page + 1).min(page_count - 1);
                                                s.preview_table_scroll
                                                    .set_offset(point(px(0.), px(0.)));
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                    }),
            )
        })
        .child(
            div()
                .id(scroll_id)
                .role(Role::List)
                .aria_label("Joined sample rows")
                .test_support()
                .w_full()
                .min_w_0()
                .max_h(px(176.))
                .overflow_scroll()
                .track_scroll(&table_scroll)
                .border_1()
                .border_color(border_col)
                .rounded(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_full()
                        .w(px(total_width.max(320.0)))
                        .child(header_row)
                        .children(body_rows),
                ),
        )
}

fn render_join_analysis_preview(
    preview: JoinAnalysisPreview,
    dialog_state: Entity<JoinDialogState>,
    cx: &App,
) -> impl IntoElement {
    let border_col = cx.theme().border;
    let warn_col = cx.theme().warning;
    let warn_fg = cx.theme().warning_foreground;
    let muted = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let card_bg = cx.theme().secondary;

    let mut headline = format!(
        "Output: {} rows (~{}) · {} matched pairs",
        format_ui_count(preview.output_rows),
        format_bytes(preview.output_bytes),
        format_ui_count(preview.matching_pairs),
    );
    if preview.many_to_many_groups > 0 {
        headline.push_str(&format!(
            " · {} many-to-many groups",
            format_ui_count(preview.many_to_many_groups)
        ));
    }
    let sample_caption = if preview.sample_rows.is_empty() {
        format!(
            "Sample output (0 rows · {} columns)",
            preview.output_headers.len()
        )
    } else {
        format!(
            "Sample output (showing {} of {} rows · {} columns)",
            preview.sample_rows.len(),
            format_ui_count(preview.output_rows),
            preview.output_headers.len()
        )
    };

    div()
        .id("join-plan-summary")
        .role(Role::Region)
        .aria_label("Join match summary and preview")
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .p_2p5()
        .border_1()
        .border_color(if preview.zero_matches {
            warn_col
        } else {
            border_col
        })
        .rounded(px(6.))
        .child(
            div()
                .id("join-preview-headline")
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(headline),
                )
                .when(preview.zero_matches, |row| {
                    row.child(
                        div()
                            .id("join-zero-match-badge")
                            .aria_label("Zero matches")
                            .test_support()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(warn_col)
                            .text_color(warn_fg)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Zero matches"),
                    )
                }),
        )
        .when_some(preview.zero_match_explanation, |el, explanation| {
            el.child(
                div()
                    .id("join-zero-match-banner")
                    .role(Role::Alert)
                    .aria_label(explanation.clone())
                    .test_support()
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(warn_col)
                    .bg(warn_col.opacity(0.14))
                    .text_size(px(11.5))
                    .text_color(fg)
                    .child(explanation),
            )
        })
        .child(
            div()
                .id("join-match-summary-sides")
                .role(Role::List)
                .aria_label("Match summary by input")
                .flex()
                .gap_2()
                .children(
                    preview
                        .sides
                        .into_iter()
                        .enumerate()
                        .map(|(side_ix, side)| {
                            let is_zero = side.input_rows > 0 && side.matching_rows == 0;
                            let mut extra = Vec::new();
                            if side.input_rows > 0 {
                                extra.push(format!(
                                    "{} unmatched",
                                    format_ui_count(side.unmatched_rows)
                                ));
                            }
                            if side.empty_key_rows > 0 {
                                extra.push(format!(
                                    "{} empty keys",
                                    format_ui_count(side.empty_key_rows)
                                ));
                            }
                            if side.duplicate_groups > 0 {
                                extra.push(format!(
                                    "{} dup groups",
                                    format_ui_count(side.duplicate_groups)
                                ));
                            }
                            let extra_line = extra.join(" · ");
                            let a11y_label = format!(
                                "{} ({}): {}{}",
                                side.role,
                                side.input_name,
                                side.match_rate.summary,
                                if extra_line.is_empty() {
                                    String::new()
                                } else {
                                    format!(", {extra_line}")
                                }
                            );
                            let pct_label = side.match_rate.percentage.clone();
                            div()
                                .id(("join-side-summary", side_ix))
                                .role(Role::ListItem)
                                .aria_label(a11y_label)
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .p_2()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(if is_zero { warn_col } else { border_col })
                                .bg(card_bg.opacity(0.45))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(fg)
                                                .child(format!(
                                                    "{} · {}",
                                                    side.role, side.input_name
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id(("join-side-rate", side_ix))
                                                .aria_label(pct_label)
                                                .test_support()
                                                .flex_shrink_0()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(if is_zero {
                                                    cx.theme().danger
                                                } else {
                                                    fg
                                                })
                                                .child(side.match_rate.percentage),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(fg)
                                        .child(side.match_rate.summary),
                                )
                                .when(!extra_line.is_empty(), |card| {
                                    card.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(muted)
                                            .child(extra_line),
                                    )
                                })
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(sample_caption),
                )
                .child(render_join_preview_table(
                    "join-preview-table-scroll",
                    &preview.output_headers,
                    &preview.sample_rows,
                    "No output rows to preview.",
                    dialog_state,
                    cx,
                )),
        )
}

fn render_join_early_preview(
    preview: JoinEarlyPreview,
    dialog_state: Entity<JoinDialogState>,
    cx: &App,
) -> impl IntoElement {
    let empty_msg = if preview.main_sample_count == 0 && preview.additional_sample_count == 0 {
        "No sample rows available yet. Click Preview to run full join analysis."
    } else if preview.skipped_clipped_keys {
        "Sample keys exceed early-preview length — click Preview to analyze all rows."
    } else {
        "No matching rows in the first sample rows — click Preview to analyze all rows."
    };
    div()
        .id("join-early-preview")
        .role(Role::Region)
        .aria_label("Join early preview")
        .test_support()
        .flex()
        .flex_col()
        .gap_1p5()
        .p_2()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(px(6.))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(cx.theme().muted_foreground)
                .child("Early preview (sample rows only — click Preview for exact counts and match rates)"),
        )
        .child(render_join_preview_table(
            "join-early-table-scroll",
            &preview.output_headers,
            &preview.sample_rows,
            empty_msg,
            dialog_state,
            cx,
        ))
}

pub fn open_join_dialog(
    controller: Entity<WorkbenchController>,
    on_open_output: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let state = cx.new(|cx| {
        let observer = cx.observe_in(
            &controller,
            window,
            |this: &mut JoinDialogState, c, window, cx| {
                this.sync_columns(&c, window, cx);
                cx.notify();
            },
        );
        let mut state = JoinDialogState {
            sides: Default::default(),
            preview_col_page: 0,
            preview_table_scroll: ScrollHandle::new(),
            _observer: observer,
        };
        state.sync_columns(&controller, window, cx);
        state
    });
    let open_output_cb = std::rc::Rc::new(on_open_output);
    let on_closed = std::rc::Rc::new(on_closed);
    let controller_close = controller.clone();
    let dialog_open = Arc::new(AtomicBool::new(true));
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let dialog_open_body = dialog_open.clone();
        let dialog_open_dest = dialog_open.clone();
        let dialog_open_close = dialog_open.clone();
        let state = state.clone();
        let c_body = controller.clone();
        let c_footer = controller.clone();
        let c_close = controller_close.clone();
        let open_output = open_output_cb.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();
        let anchor_result = anchor.clone();

        let (busy, ready_to_analyze, has_plan, can_write, finished_path) = {
            let wf = controller.read(cx).join();
            (
                wf.busy(),
                wf.ready_to_analyze(),
                wf.plan.is_some(),
                !wf.busy()
                    && wf.plan.is_some()
                    && wf.destination.is_some()
                    && wf.confirmations_complete(),
                wf.result.as_ref().map(|r| r.destination.clone()),
            )
        };

        let c_preview = c_footer.clone();
        let c_dest = c_footer.clone();
        let c_write = c_footer.clone();
        let c_cancel = c_footer.clone();
        let c_reset = c_footer.clone();

        dialog
            .title("Join Files")
            .w(px(760.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let open_tabs = c_body.read(cx).join_open_tab_choices();
                let wf = c_body.read(cx).join();
                let busy = wf.busy();
                let mode = wf.mode;
                let ignore_case = wf.ignore_ascii_case;
                let req_unique = wf.require_unique;
                let side_has_header = [wf.formats[0].has_header, wf.formats[1].has_header];
                let side_is_open_tab = [
                    matches!(wf.sides[0], Some(JoinSideSource::OpenTab { .. })),
                    matches!(wf.sides[1], Some(JoinSideSource::OpenTab { .. })),
                ];
                let pair_count = state.read(cx).sides[0].rows.len();
                let out_cols = wf.output_columns.clone();
                let side_labels: [String; 2] = [0, 1].map(|s| match wf.sides[s].as_ref() {
                    None => "Not selected".into(),
                    Some(JoinSideSource::File(p)) => p
                        .file_name()
                        .unwrap_or(p.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    Some(JoinSideSource::OpenTab { label, .. }) => format!("{label} (open tab)"),
                });
                let needs_expansion = wf.needs_expansion_confirmation();
                let needs_layout = wf.needs_layout_confirmation();
                let ack_expansion = wf.acknowledge_expansion;
                let ack_layout = wf.acknowledge_layout;
                let analysis_preview = wf.analysis_preview();
                let early_preview = if analysis_preview.is_none() {
                    wf.early_preview()
                } else {
                    None
                };
                let dialog_open_browse = dialog_open_body.clone();
                let dest_label = wf
                    .destination
                    .as_ref()
                    .map(|p| format!("Output: {}", p.display()));
                let progress_text = wf
                    .analysis_progress()
                    .map(|p| format!("Preview: {}…", p.phase.label()))
                    .or_else(|| {
                        wf.write_progress()
                            .map(|p| format!("Creating joined file: {}…", p.phase.label()))
                    });
                let result_text = wf.result.as_ref().map(|r| {
                    format!(
                        "Created joined file with {} rows ({}) at {}",
                        r.data_rows,
                        format_bytes(r.bytes_written),
                        r.destination.display()
                    )
                });
                let message = wf.message.clone();

                let body = div()
                    .id("join-dialog-scroll")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .max_h(px(500.))
                    .overflow_y_scroll()
                    // Side pickers (Main & Additional side-by-side so bottom preview stays visible)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children([0usize, 1usize].into_iter().map(|side| {
                                let c_browse = c_body.clone();
                                let c_clear = c_body.clone();
                                let c_unique = c_body.clone();
                                let dialog_open_side = dialog_open_browse.clone();
                                let title = if side == 0 {
                                    "Main input"
                                } else {
                                    "Additional input"
                                };
                                let tabs_for_side = open_tabs.clone();
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .p_2()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .rounded(px(4.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_size(px(12.))
                                                    .child(title),
                                            )
                                            .child(div().flex_1())
                                            .child(
                                                Button::new(("join-browse", side))
                                                    .label("Browse File…")
                                                    .xsmall()
                                                    .disabled(busy)
                                                    .on_click(move |_, _, cx| {
                                                        let sel = cx.prompt_for_paths(
                                                            PathPromptOptions {
                                                                files: true,
                                                                directories: false,
                                                                multiple: false,
                                                                prompt: Some(
                                                                    format!("Select {title}").into(),
                                                                ),
                                                            },
                                                        );
                                                        let c_browse = c_browse.clone();
                                                        let dialog_open_side =
                                                            dialog_open_side.clone();
                                                        cx.spawn(async move |cx| {
                                                            if let Ok(Ok(Some(paths))) = sel.await
                                                                && dialog_open_side
                                                                    .load(AtomicOrdering::Acquire)
                                                                && let Some(path) =
                                                                    paths.into_iter().next()
                                                            {
                                                                cx.update(|cx| {
                                                                    c_browse.update(cx, |c, cx| {
                                                                        let _ = c
                                                                            .join_set_file_side(
                                                                                side, path, cx,
                                                                            );
                                                                    });
                                                                });
                                                            }
                                                        })
                                                        .detach();
                                                    }),
                                            )
                                            .child(
                                                Button::new(("join-clear", side))
                                                    .label("Clear")
                                                    .ghost()
                                                    .xsmall()
                                                    .disabled(busy)
                                                    .on_click(move |_, _, cx| {
                                                        c_clear.update(cx, |c, cx| {
                                                            c.join_clear_side(side, cx);
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(side_labels[side].clone()),
                                    )
                                    .when(!tabs_for_side.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .id(("join-open-tabs-scroll", side))
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1()
                                                .max_h(px(52.))
                                                .overflow_y_scroll()
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child("Use open tab:"),
                                                )
                                                .children(tabs_for_side.into_iter().map(
                                                    |(doc_id, label, _)| {
                                                        let c_tab = c_body.clone();
                                                        Button::new((
                                                            "join-open-tab",
                                                            side * 10_000
                                                                + doc_id.raw() as usize,
                                                        ))
                                                        .label(label)
                                                        .ghost()
                                                        .xsmall()
                                                        .disabled(busy)
                                                        .on_click(move |_, _, cx| {
                                                            c_tab.update(cx, |c, cx| {
                                                                let _ = c.join_set_open_tab_side(
                                                                    side, doc_id, cx,
                                                                );
                                                            });
                                                        })
                                                    },
                                                )),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_2()
                                            .child({
                                                let c_hdr = c_body.clone();
                                                Checkbox::new(("join-has-header", side))
                                                    .label("First row is header")
                                                    .checked(side_has_header[side])
                                                    .disabled(busy || side_is_open_tab[side])
                                                    .on_click(move |checked, _, cx| {
                                                        c_hdr.update(cx, |c, cx| {
                                                            let _ = c.join_set_side_has_header(
                                                                side, *checked, cx,
                                                            );
                                                        });
                                                    })
                                            })
                                            .child(
                                                Checkbox::new(("join-unique", side))
                                                    .label("Require unique keys")
                                                    .checked(req_unique[side])
                                                    .disabled(busy)
                                                    .on_click(move |checked, _, cx| {
                                                        c_unique.update(cx, |c, cx| {
                                                            c.join_set_require_unique(
                                                                side, *checked, cx,
                                                            );
                                                        });
                                                    }),
                                            ),
                                    )
                            })),
                    )
                    // Join mode selector & case sensitivity
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::MEDIUM).child("Join mode:"))
                            .children(JOIN_MODES.into_iter().enumerate().map(|(ix, (m, label))| {
                                let c_mode = c_body.clone();
                                let btn = Button::new(("join-mode", ix))
                                    .label(label)
                                    .small()
                                    .disabled(busy)
                                    .on_click(move |_, _, cx| {
                                        c_mode.update(cx, |c, cx| c.join_set_mode(m, cx));
                                    });
                                if m == mode { btn.primary() } else { btn.ghost() }
                            }))
                            .child(div().flex_1())
                            .child({
                                let c_case = c_body.clone();
                                Checkbox::new("join-ignore-case")
                                    .label("Ignore ASCII case")
                                    .checked(ignore_case)
                                    .disabled(busy)
                                    .on_click(move |checked, _, cx| {
                                        c_case.update(cx, |c, cx| {
                                            c.join_set_ignore_ascii_case(*checked, cx);
                                        });
                                    })
                            }),
                    )
                    // Composite key pairs
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("Match rows where"),
                                    )
                                    .child({
                                        let c_add_key = c_body.clone();
                                        Button::new("join-add-key")
                                            .label("+ Add matching condition")
                                            .ghost()
                                            .xsmall()
                                            .disabled(busy || pair_count >= 16)
                                            .on_click(move |_, _, cx| {
                                                c_add_key.update(cx, |c, cx| {
                                                    c.join_add_key_pair(cx);
                                                });
                                            })
                                    }),
                            )
                            .children((0..pair_count).map(|pair_ix| {
                                let c_rm = c_body.clone();
                                let picker = |side: usize, id, label| {
                                    let pickers = &state.read(cx).sides[side];
                                    let (select, _) = &pickers.rows[pair_ix];
                                    div().flex_1().min_w_0().child(
                                        Select::new(select)
                                            .id((id, pair_ix))
                                            .small()
                                            .title_prefix(format!("{label}: "))
                                            .placeholder(format!("{label} column"))
                                            .accessibility_label(format!("Condition {}: {label} column", pair_ix + 1))
                                            .search_placeholder("Find column…")
                                            .disabled(busy || pickers.columns.is_empty()),
                                    )
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(pair_ix > 0, |row| row.child(div().child("AND")))
                                    .child(picker(0, "join-key-main", "Main"))
                                    .child(div().child("equals"))
                                    .child(picker(1, "join-key-add", "Additional"))
                                    .when(pair_count > 1, |row| {
                                        row.child(
                                            Button::new(("join-key-rm", pair_ix))
                                                .label("×")
                                                .ghost()
                                                .xsmall()
                                                .disabled(busy)
                                                .on_click(move |_, _, cx| {
                                                    c_rm.update(cx, |c, cx| {
                                                        c.join_remove_key_pair(pair_ix, cx);
                                                    });
                                                }),
                                        )
                                    })
                            })),
                    )
                    // Output columns
                    .when(!out_cols.is_empty(), |el| {
                        let total = out_cols.len();
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(format!("Output columns ({total})")),
                                )
                                .child(
                                    div()
                                        .id("join-output-cols-list")
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .max_h(px(88.))
                                        .overflow_y_scroll()
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .rounded(px(4.))
                                        .p_1p5()
                                        .children(out_cols.iter().enumerate().map(|(ix, col)| {
                                            let c_t = c_body.clone();
                                            let c_u = c_body.clone();
                                            let c_d = c_body.clone();
                                            let src_tag = match col.source {
                                                JoinSource::Main => "Main",
                                                JoinSource::Additional => "Add",
                                            };
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    Checkbox::new(("join-out-col", ix))
                                                        .label(format!("[{src_tag}] {}", col.name))
                                                        .checked(col.included)
                                                        .disabled(busy)
                                                        .on_click(move |checked, _, cx| {
                                                            c_t.update(cx, |c, cx| {
                                                                c.join_toggle_output_column(
                                                                    ix, *checked, cx,
                                                                );
                                                            });
                                                        }),
                                                )
                                                .child(div().flex_1())
                                                .child(
                                                    Button::new(("join-col-up", ix))
                                                        .label("↑")
                                                        .ghost()
                                                        .xsmall()
                                                        .disabled(busy || ix == 0)
                                                        .on_click(move |_, _, cx| {
                                                            c_u.update(cx, |c, cx| {
                                                                c.join_move_output_column(
                                                                    ix,
                                                                    ix - 1,
                                                                    cx,
                                                                );
                                                            });
                                                        }),
                                                )
                                                .child(
                                                    Button::new(("join-col-dn", ix))
                                                        .label("↓")
                                                        .ghost()
                                                        .xsmall()
                                                        .disabled(busy || ix + 1 >= total)
                                                        .on_click(move |_, _, cx| {
                                                            c_d.update(cx, |c, cx| {
                                                                c.join_move_output_column(
                                                                    ix,
                                                                    ix + 1,
                                                                    cx,
                                                                );
                                                            });
                                                        }),
                                                )
                                        })),
                                ),
                        )
                    })
                    .when_some(progress_text, |el, text| {
                        el.child(
                            div()
                                .id("join-progress")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(text),
                        )
                    })
                    .when_some(analysis_preview, |el, preview| {
                        el.child(render_join_analysis_preview(preview, state.clone(), cx))
                    })
                    .when_some(early_preview, |el, preview| {
                        el.child(render_join_early_preview(preview, state.clone(), cx))
                    })
                    .when(needs_expansion, |el| {
                        let c_exp = c_body.clone();
                        el.child(
                            Checkbox::new("join-ack-expansion")
                                .label("I understand many-to-many key matches expand output rows")
                                .checked(ack_expansion)
                                .disabled(busy)
                                .on_click(move |checked, _, cx| {
                                    c_exp.update(cx, |c, cx| {
                                        c.join_set_acknowledge_expansion(*checked, cx);
                                    });
                                }),
                        )
                    })
                    .when(needs_layout, |el| {
                        let c_lay = c_body.clone();
                        el.child(
                            Checkbox::new("join-ack-layout")
                                .label("I reviewed the additional columns detected beyond initial headers")
                                .checked(ack_layout)
                                .disabled(busy)
                                .on_click(move |checked, _, cx| {
                                    c_lay.update(cx, |c, cx| {
                                        c.join_set_acknowledge_layout(*checked, cx);
                                    });
                                }),
                        )
                    })
                    .when_some(dest_label, |el, label| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(label),
                        )
                    })
                    .when_some(result_text, |el, text| {
                        el.child(
                            div()
                                .id("join-result")
                                .role(Role::Status)
                                .aria_label(text.clone())
                                .test_support()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(text),
                        )
                    })
                    .when_some(message, |el, msg| {
                        el.child(
                            div()
                                .id("join-message")
                                .role(Role::Alert)
                                .aria_label(msg.clone())
                                .test_support()
                                .text_size(px(12.))
                                .text_color(cx.theme().danger)
                                .child(msg),
                        )
                    });
                content.child(body)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(busy, |f| {
                        f.child(
                            Button::new("join-cancel-job")
                                .label("Cancel Job")
                                .danger()
                                .small()
                                .on_click(move |_, _, cx| {
                                    c_cancel.update(cx, |c, cx| c.join_cancel(cx));
                                }),
                        )
                    })
                    .child(
                        Button::new("join-reset")
                            .label("Reset")
                            .ghost()
                            .small()
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                c_reset.update(cx, |c, cx| {
                                    c.join_clear_side(0, cx);
                                    c.join_clear_side(1, cx);
                                });
                            }),
                    )
                    .child(anchor_el.element())
                    .child(
                        Button::new("join-close")
                            .label("Close")
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    )
                    .child(
                        Button::new("join-preview")
                            .label("Preview")
                            .small()
                            .disabled(!ready_to_analyze)
                            .on_click(move |_, _, cx| {
                                c_preview.update(cx, |c, cx| c.join_start_analysis(cx));
                            }),
                    )
                    .child(
                        Button::new("join-choose-dest")
                            .label("Choose Output…")
                            .small()
                            .disabled(busy || !has_plan)
                            .on_click(move |_, _, cx| {
                                let default_dir = std::env::current_dir()
                                    .unwrap_or_else(|_| PathBuf::from("."));
                                let sel = cx.prompt_for_new_path(&default_dir, Some("joined.csv"));
                                let c_dest = c_dest.clone();
                                let dialog_open_dest = dialog_open_dest.clone();
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = sel.await
                                        && dialog_open_dest.load(AtomicOrdering::Acquire)
                                    {
                                        cx.update(|cx| {
                                            c_dest.update(cx, |c, cx| {
                                                let _ = c.join_prepare_destination(path, cx);
                                            });
                                        });
                                    }
                                })
                                .detach();
                            }),
                    )
                    .child(
                        Button::new("join-run")
                            .label("Create Joined File")
                            .primary()
                            .small()
                            .disabled(!can_write)
                            .on_click(move |_, _, cx| {
                                c_write.update(cx, |c, cx| {
                                    let _ = c.join_start_write(cx);
                                });
                            }),
                    )
                    .when_some(finished_path, |f, out_path| {
                        let open_output = open_output.clone();
                        f.child(
                            Button::new("join-open-result")
                                .label("Open Joined File")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    anchor_result.cancel(window, cx);
                                    open_output(out_path.clone(), window, cx);
                                }),
                        )
                    }),
            )
            .on_close(move |_, window, cx| {
                dialog_open_close.store(false, AtomicOrdering::Release);
                // Always release open-tab DocumentLeases when Join Files closes.
                c_close.update(cx, |c, cx| c.join_release_all(cx));
                on_closed(window, cx);
            })
    });
}

// =============================================================================
// 3. Inspect File & Recovery Dialog
// =============================================================================

struct InspectDialogState {
    controller: Entity<WorkbenchController>,
    delimiter: Entity<ChoiceState>,
    header_mode: Entity<ChoiceState>,
    encoding: Entity<ChoiceState>,
    last_finding: std::cell::Cell<Option<usize>>,
    findings_scroll: ScrollHandle,
    preview_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

fn inspection_summary(report: &InspectionReport) -> String {
    let status = match report.status {
        InspectionStatus::Complete => "Complete",
        InspectionStatus::Stopped => "Stopped",
        InspectionStatus::Cancelled => "Cancelled",
    };
    let mut summary = format!(
        "{status} · {} of {} bytes scanned · {} record{} · {} finding{}",
        format_ui_count(report.bytes_scanned),
        format_ui_count(report.total_bytes),
        format_ui_count(report.records),
        if report.records == 1 { "" } else { "s" },
        format_ui_count(report.total_findings),
        if report.total_findings == 1 { "" } else { "s" },
    );
    if report.total_findings > report.findings.len() as u64 {
        summary.push_str(&format!(
            " ({} shown)",
            format_ui_count(report.findings.len() as u64)
        ));
    }
    summary
}

/// Use the actual layout, including wrapped lines. File offsets and line
/// counts do not identify a position in escaped, proportional text.
fn inspection_preview(
    preview: &quarry_core::SourcePreview,
    scroll: &ScrollHandle,
    reveal: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut text = StyledText::new(preview.text.clone());
    if let Some(range) = preview.marker.clone() {
        text = text.with_highlights([(
            range,
            HighlightStyle {
                background_color: Some(cx.theme().primary),
                color: Some(cx.theme().primary_foreground),
                ..Default::default()
            },
        )]);
    }
    let layout = text.layout().clone();
    let marker = preview.marker.as_ref().map(|range| range.start);
    div()
        .when(reveal, |el| {
            el.on_children_prepainted({
                let scroll = scroll.clone();
                move |_, window, _| {
                    let mut offset = point(px(0.), px(0.));
                    if let Some(pos) = marker.and_then(|start| layout.position_for_index(start)) {
                        offset.y = (scroll.offset().y + scroll.bounds().center().y - pos.y)
                            .clamp(-scroll.max_offset().y, px(0.));
                    }
                    if offset != scroll.offset() {
                        scroll.set_offset(offset);
                        window.request_animation_frame();
                    }
                }
            })
        })
        .id("inspect-source-preview")
        .test_support()
        .track_scroll(scroll)
        .flex_shrink_0()
        .max_h(px(120.))
        .overflow_y_scroll()
        .p_2()
        .rounded(px(4.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().secondary)
        .text_size(px(11.))
        .child(div().id("inspect-preview-text").test_support().child(text))
}

fn inspection_detail(d: &Diagnostic, cx: &App) -> impl IntoElement + use<> {
    div()
        .id("inspect-finding-detail")
        .role(Role::Region)
        .aria_label(d.details())
        .test_support()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap_1()
        .text_size(px(12.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(d.message.clone()),
        )
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(d.location_lines().join(" · ")),
        )
        .child(d.advice.clone())
}

pub fn open_inspect_dialog(
    controller: Entity<WorkbenchController>,
    window_id: WindowId,
    on_open_recovered: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (initial_delimiter, init_hdr, init_enc) = {
        let wf = controller.read(cx).inspect();
        (
            wf.delimiter,
            header_mode_to_index(wf.header_mode),
            encoding_to_index(wf.encoding),
        )
    };
    let delimiter = make_select(
        delimiter_labels(initial_delimiter),
        delimiter_to_index(initial_delimiter),
        window,
        cx,
    );
    let header_mode = make_select(HEADER_MODE_LABELS.map(str::to_owned), init_hdr, window, cx);
    let encoding = make_select(ENCODING_LABELS.map(str::to_owned), init_enc, window, cx);

    let state = cx.new(|cx| {
        let c1 = controller.clone();
        let c2 = controller.clone();
        let c3 = controller.clone();
        let d_ref = delimiter.clone();
        let h_ref = header_mode.clone();
        let e_ref = encoding.clone();
        let sync_opts = move |ctrl: &Entity<WorkbenchController>,
                              d_ent: &Entity<ChoiceState>,
                              h_ent: &Entity<ChoiceState>,
                              e_ent: &Entity<ChoiceState>,
                              cx: &mut App| {
            let index = *d_ent.read(cx).selected_value().unwrap_or(&0);
            let d = if index == delimiter_to_index(initial_delimiter) {
                initial_delimiter
            } else {
                delimiter_from_index(index)
            };
            let h = header_mode_from_index(*h_ent.read(cx).selected_value().unwrap_or(&0));
            let e = encoding_from_label(*e_ent.read(cx).selected_value().unwrap_or(&0));
            ctrl.update(cx, |c, cx| c.inspect_set_options(d, h, e, cx));
        };
        let subs = vec![
            cx.observe(&controller, |_, _, cx| cx.notify()),
            {
                let h = h_ref.clone();
                let e = e_ref.clone();
                cx.subscribe_in(
                    &delimiter,
                    window,
                    move |_, d, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                        sync_opts(&c1, d, &h, &e, cx);
                    },
                )
            },
            {
                let d = d_ref.clone();
                let e = e_ref.clone();
                cx.subscribe_in(
                    &header_mode,
                    window,
                    move |_, h, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                        sync_opts(&c2, &d, h, &e, cx);
                    },
                )
            },
            {
                let d = d_ref.clone();
                let h = h_ref.clone();
                cx.subscribe_in(
                    &encoding,
                    window,
                    move |_, e, _: &SelectEvent<SearchableVec<Choice>>, _, cx| {
                        sync_opts(&c3, &d, &h, e, cx);
                    },
                )
            },
        ];
        InspectDialogState {
            controller: controller.clone(),
            delimiter: delimiter.clone(),
            header_mode: header_mode.clone(),
            encoding: encoding.clone(),
            last_finding: std::cell::Cell::new(None),
            findings_scroll: ScrollHandle::new(),
            preview_scroll: ScrollHandle::new(),
            _subs: subs,
        }
    });

    let open_recovered_cb = std::rc::Rc::new(on_open_recovered);
    let on_closed = std::rc::Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);
    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let state_body = state.clone();
        let c_footer = controller.clone();
        let open_recovered = open_recovered_cb.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();
        let anchor_result = anchor.clone();
        let anchor_jump = anchor.clone();

        let (
            busy,
            has_path,
            header_offset_unsupported,
            has_selected,
            recovered_path,
            suggested_dir,
        ) = {
            let wf = controller.read(cx).inspect();
            let dir = wf
                .display_path
                .as_ref()
                .and_then(|p| p.parent())
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf();
            (
                wf.busy(),
                wf.path.is_some(),
                wf.header_offset_unsupported(),
                !wf.selected.is_empty() && wf.report.is_some(),
                wf.recovery_result.as_ref().map(|r| r.destination.clone()),
                dir,
            )
        };
        let c_inspect = c_footer.clone();
        let state_inspect = state.clone();
        let c_recover = c_footer.clone();
        let c_cancel = c_footer.clone();

        dialog
            .title("Inspect File & Recovery")
            .w(px(700.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let st = state_body.read(cx);
                let ctrl = st.controller.clone();
                let wf = ctrl.read(cx).inspect();
                let busy = wf.busy();
                let target_label = wf
                    .display_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "No file selected".into());
                let findings: Vec<(usize, String, bool, bool)> = wf
                    .report
                    .as_ref()
                    .map(|r| {
                        r.findings
                            .iter()
                            .enumerate()
                            .map(|(ix, d)| {
                                let mut label = format!("{} · {}", ix + 1, d.kind.label());
                                if let Some(record) = d.record {
                                    label.push_str(&format!(" · Record {record}"));
                                }
                                (ix, label, r.can_omit(ix), wf.selected.contains(&ix))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let can_omit_any = findings.iter().any(|row| row.2);
                let selected_count = wf.selected.len();
                let report = wf.report.as_ref();
                let focused = report.and_then(|r| r.findings.get(wf.focused));
                // Reveal a newly selected finding once. Subsequent repaints
                // must leave a user's scroll position alone.
                let selection = focused.map(|_| wf.focused);
                let reveal = st.last_finding.replace(selection) != selection;
                if reveal && let Some(report) = report {
                    if wf.focused + 1 == report.findings.len() {
                        st.findings_scroll.scroll_to_bottom();
                    } else {
                        st.findings_scroll.scroll_to_item(wf.focused);
                    }
                }
                let can_jump = wf
                    .target_doc_id
                    .is_some_and(|doc| ctrl.read(cx).scheduler().window_of(doc) == Some(window_id))
                    && wf.finding_jump_target(wf.focused).is_some();
                let focused_ix = wf.focused;
                let progress_text = wf.progress().map(|p| {
                    format!(
                        "Scanning {} / {}…",
                        format_bytes(p.bytes_scanned),
                        format_bytes(p.total_bytes)
                    )
                });
                let recovery_text = wf.recovery_result.as_ref().map(|r| {
                    format!(
                        "Wrote recovery copy ({} rows retained, {} omitted) to {}",
                        r.retained_records,
                        r.removed_records,
                        r.destination.display()
                    )
                });
                let message = wf.message.clone();

                let c_browse = ctrl.clone();
                let c_all = ctrl.clone();
                let c_jump = ctrl.clone();
                let jump_close = anchor_jump.clone();
                let delim_ent = st.delimiter.clone();
                let hdr_ent = st.header_mode.clone();
                let enc_ent = st.encoding.clone();

                let body = div()
                    .id("inspect-dialog-scroll")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(target_label),
                            )
                            .child(
                                Button::new("inspect-browse")
                                    .label("Choose File…")
                                    .small()
                                    .disabled(busy)
                                    .on_click({
                                        let delim_reset = delim_ent.clone();
                                        let hdr_reset = hdr_ent.clone();
                                        let enc_reset = enc_ent.clone();
                                        move |_, window, cx| {
                                            let sel = cx.prompt_for_paths(PathPromptOptions {
                                                files: true,
                                                directories: false,
                                                multiple: false,
                                                prompt: Some("Select file to inspect".into()),
                                            });
                                            let c_browse = c_browse.clone();
                                            let wh = window.window_handle();
                                            let delim_reset = delim_reset.clone();
                                            let hdr_reset = hdr_reset.clone();
                                            let enc_reset = enc_reset.clone();
                                            cx.spawn(async move |cx| {
                                                if let Ok(Ok(Some(paths))) = sel.await
                                                    && let Some(path) = paths.into_iter().next()
                                                {
                                                    let _ = wh.update(cx, |_, window, cx| {
                                                        c_browse.update(cx, |c, cx| {
                                                            c.inspect_configure_path(path, cx);
                                                        });
                                                        delim_reset.update(cx, |s, cx| {
                                                            s.set_selected_value(
                                                                &0usize, window, cx,
                                                            );
                                                        });
                                                        hdr_reset.update(cx, |s, cx| {
                                                            s.set_selected_value(
                                                                &0usize, window, cx,
                                                            );
                                                        });
                                                        enc_reset.update(cx, |s, cx| {
                                                            s.set_selected_value(
                                                                &0usize, window, cx,
                                                            );
                                                        });
                                                    });
                                                }
                                            })
                                            .detach();
                                        }
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(140.))
                                    .child(Select::new(&delim_ent).small().disabled(busy)),
                            )
                            .child(
                                div()
                                    .w(px(180.))
                                    .child(Select::new(&hdr_ent).small().disabled(busy)),
                            )
                            .child(
                                div()
                                    .w(px(150.))
                                    .child(Select::new(&enc_ent).small().disabled(busy)),
                            ),
                    )
                    .when_some(progress_text, |el, text| {
                        el.child(
                            div()
                                .id("inspect-progress")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child(text),
                        )
                    })
                    .when_some(report, |el, report| {
                        let summary = inspection_summary(report);
                        el.child(
                            div()
                                .id("inspect-summary")
                                .role(Role::Status)
                                .aria_label(summary.clone())
                                .test_support()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .when(report.status == InspectionStatus::Stopped, |el| {
                                    el.text_color(cx.theme().danger)
                                })
                                .child(summary),
                        )
                    })
                    .when(!findings.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(px(12.)).child(if can_omit_any {
                                    format!("{selected_count} selected for omission")
                                } else {
                                    "No records eligible for omission".to_owned()
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .when(can_jump, |btns| {
                                            btns.child(
                                                Button::new("inspect-jump")
                                                    .label("Jump to Row")
                                                    .ghost()
                                                    .xsmall()
                                                    .disabled(busy)
                                                    .on_click(move |_, window, cx| {
                                                        if c_jump.update(cx, |c, cx| {
                                                            c.inspect_jump_to_finding(
                                                                window_id, focused_ix, cx,
                                                            )
                                                        }) {
                                                            jump_close.cancel(window, cx);
                                                        }
                                                    }),
                                            )
                                        })
                                        .child(
                                            Button::new("inspect-select-all")
                                                .label("Select All Eligible")
                                                .ghost()
                                                .xsmall()
                                                .disabled(busy || !can_omit_any)
                                                .on_click(move |_, _, cx| {
                                                    c_all.update(cx, |c, cx| {
                                                        c.inspect_select_all_eligible(cx);
                                                    });
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("inspect-findings-list")
                                .track_scroll(&st.findings_scroll)
                                .test_support()
                                .flex()
                                .flex_col()
                                .flex_shrink_0()
                                .gap_1()
                                .max_h(px(96.))
                                .overflow_y_scroll()
                                .border_1()
                                .border_color(cx.theme().border)
                                .rounded(px(4.))
                                .p_1p5()
                                .children(findings.into_iter().map(
                                    |(ix, label, can_omit, checked)| {
                                        let c_tog = ctrl.clone();
                                        let c_foc = ctrl.clone();
                                        div()
                                            .flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1()
                                            .when(can_omit, |row| {
                                                row.child(
                                                    Checkbox::new(("inspect-omit", ix))
                                                        .checked(checked)
                                                        .disabled(busy)
                                                        .on_click(move |_, _, cx| {
                                                            c_tog.update(cx, |c, cx| {
                                                                c.inspect_toggle_finding(ix, cx);
                                                            });
                                                        }),
                                                )
                                            })
                                            .child(
                                                Button::new(("inspect-focus", ix))
                                                    .label(label)
                                                    .ghost()
                                                    .when(focused_ix == ix, |b| b.primary())
                                                    .xsmall()
                                                    .on_click(move |_, _, cx| {
                                                        c_foc.update(cx, |c, cx| {
                                                            c.inspect_focus_finding(ix, cx);
                                                        });
                                                    }),
                                            )
                                    },
                                )),
                        )
                    })
                    .when_some(focused, |el, d| el.child(inspection_detail(d, cx)))
                    .when_some(wf.preview.as_ref(), |el, preview| {
                        el.child(inspection_preview(preview, &st.preview_scroll, reveal, cx))
                    })
                    .when_some(recovery_text, |el, text| {
                        el.child(
                            div()
                                .id("inspect-recovery-result")
                                .role(Role::Status)
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(text),
                        )
                    })
                    .when_some(message, |el, msg| {
                        el.child(
                            div()
                                .id("inspect-message")
                                .role(Role::Alert)
                                .text_size(px(12.))
                                .text_color(cx.theme().danger)
                                .child(msg),
                        )
                    });
                content.child(body)
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(busy, |f| {
                        f.child(
                            Button::new("inspect-cancel-job")
                                .label("Cancel Job")
                                .danger()
                                .small()
                                .on_click(move |_, _, cx| {
                                    c_cancel.update(cx, |c, cx| c.inspect_cancel(cx));
                                }),
                        )
                    })
                    .child(anchor_el.element())
                    .child(
                        Button::new("inspect-close")
                            .label("Close")
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    )
                    .child(
                        Button::new("inspect-run")
                            .label("Inspect")
                            .primary()
                            .small()
                            .disabled(busy || !has_path || header_offset_unsupported)
                            .on_click(move |_, _, cx| {
                                // Even a rescan that completes between frames is a new selection.
                                state_inspect.read(cx).last_finding.set(None);
                                c_inspect.update(cx, |c, cx| c.inspect_start(cx));
                            }),
                    )
                    .child(
                        Button::new("inspect-recover")
                            .label("Create Recovery Copy…")
                            .small()
                            .disabled(busy || !has_selected)
                            .on_click(move |_, _, cx| {
                                let sel =
                                    cx.prompt_for_new_path(&suggested_dir, Some("recovered.csv"));
                                let c_recover = c_recover.clone();
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = sel.await {
                                        cx.update(|cx| {
                                            c_recover.update(cx, |c, cx| {
                                                let _ = c.inspect_start_recovery(path, cx);
                                            });
                                        });
                                    }
                                })
                                .detach();
                            }),
                    )
                    .when_some(recovered_path, |f, out_path| {
                        let open_recovered = open_recovered.clone();
                        f.child(
                            Button::new("inspect-open-recovered")
                                .label("Open Recovery Copy")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    anchor_result.cancel(window, cx);
                                    open_recovered(out_path.clone(), window, cx);
                                }),
                        )
                    }),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

// =============================================================================
// 4. Temporary Storage & Index Cache Dialog
// =============================================================================

pub fn open_temporary_storage_dialog(
    controller: Entity<WorkbenchController>,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    controller.update(cx, |c, cx| c.start_storage_inspection(cx));
    let observer = cx.new(|cx| {
        let sub = cx.observe(&controller, |_, _, cx| cx.notify());
        (controller.clone(), sub)
    });
    let action_error = cx.new(|_| Option::<String>::None);
    let initial_wrap_mb =
        (controller.read(cx).word_wrap_auto_disable_bytes() / 1_000_000).to_string();
    let wrap_threshold_input =
        cx.new(|cx| InputState::new(window, cx).default_value(initial_wrap_mb));
    let wrap_threshold_status = cx.new(|_| Option::<String>::None);
    let on_closed = std::rc::Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let _obs = observer.read(cx);
        let c_body = controller.clone();
        let err_state = action_error.clone();
        let wrap_input = wrap_threshold_input.clone();
        let wrap_status = wrap_threshold_status.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();

        dialog
            .title("Temporary Storage & Index Cache")
            .w(px(560.))
            .overlay_closable(false)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let c = c_body.read(cx);
                let dir_display = c.working_directory().display().to_string();
                let is_custom = c.custom_working_directory();
                let load_error = c.storage_load_error().map(str::to_owned);
                let checking = c.storage_check_running();
                let check_res = c.storage_check_result().cloned();
                let cache_enabled = c.index_cache_enabled();
                let require_zstd_checksum = c.require_zstd_checksum();
                let cache_clearing = c.cache_clear_running();
                let cache_status = c.cache_clear_status().cloned();
                let wrap_threshold_bytes = c.word_wrap_auto_disable_bytes();
                let wrap_status_msg = wrap_status.read(cx).clone();
                let local_err = err_state.read(cx).clone();

                let c_choose = c_body.clone();
                let c_reset = c_body.clone();
                let c_cache_tog = c_body.clone();
                let c_zstd_ck = c_body.clone();
                let c_cache_clr = c_body.clone();
                let c_wrap_apply = c_body.clone();
                let err_choose = err_state.clone();
                let err_reset = err_state.clone();
                let err_cache = err_state.clone();
                let err_zstd_ck = err_state.clone();
                let err_wrap = err_state.clone();
                let wrap_input_apply = wrap_input.clone();
                let wrap_status_apply = wrap_status.clone();

                let space_line = if checking {
                    "Checking temporary folder space…".to_owned()
                } else {
                    match check_res {
                        Some(Ok((space, retained))) => format!(
                            "Free space: {} · Retained working files: {}",
                            format_bytes(space.available_bytes),
                            format_bytes(retained)
                        ),
                        Some(Err(err)) => format!("Storage warning: {err}"),
                        None => "Storage check not run yet.".to_owned(),
                    }
                };

                let body = div()
                    .id("storage-dialog-scroll")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(if is_custom {
                                        "Temporary folder (Custom)"
                                    } else {
                                        "Temporary folder (System Default)"
                                    }),
                            )
                            .child(
                                div()
                                    .id("storage-folder-path")
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(dir_display),
                            )
                            .child(
                                div()
                                    .id("storage-space-readout")
                                    .text_size(px(12.))
                                    .child(space_line),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .mt_1()
                                    .child(
                                        Button::new("storage-choose-folder")
                                            .label("Choose Folder…")
                                            .small()
                                            .on_click(move |_, _, cx| {
                                                let sel = cx.prompt_for_paths(PathPromptOptions {
                                                    files: false,
                                                    directories: true,
                                                    multiple: false,
                                                    prompt: Some("Choose temporary folder".into()),
                                                });
                                                let c_choose = c_choose.clone();
                                                let err_choose = err_choose.clone();
                                                cx.spawn(async move |cx| {
                                                    if let Ok(Ok(Some(paths))) = sel.await
                                                        && let Some(dir) = paths.into_iter().next()
                                                    {
                                                        cx.update(|cx| {
                                                            let res = c_choose.update(cx, |c, cx| {
                                                                c.set_scratch_directory(dir, cx)
                                                            });
                                                            err_choose.update(cx, |e, cx| {
                                                                *e = res.err();
                                                                cx.notify();
                                                            });
                                                        });
                                                    }
                                                })
                                                .detach();
                                            }),
                                    )
                                    .child(
                                        Button::new("storage-reset-default")
                                            .label("Reset to Default")
                                            .ghost()
                                            .small()
                                            .disabled(!is_custom)
                                            .on_click(move |_, _, cx| {
                                                let res = c_reset.update(cx, |c, cx| {
                                                    c.reset_scratch_directory(cx)
                                                });
                                                err_reset.update(cx, |e, cx| {
                                                    *e = res.err();
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Adaptive out-of-core memory budget: {} per background sort, join, or duplicate scan. Temporary working copies are removed automatically when tabs close.",
                                format_bytes(ADAPTIVE_MEMORY_BUDGET_BYTES)
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                Checkbox::new("storage-index-cache-toggle")
                                    .label("Enable persistent sidecar index cache for faster reopens")
                                    .checked(cache_enabled)
                                    .on_click(move |checked, _, cx| {
                                        let res = c_cache_tog.update(cx, |c, cx| {
                                            c.set_index_cache_enabled(*checked, cx)
                                        });
                                        err_cache.update(cx, |e, cx| {
                                            *e = res.err();
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        Checkbox::new("storage-require-zstd-checksum-toggle")
                                            .label(
                                                "Require Zstandard (.zst) content checksums when opening",
                                            )
                                            .checked(require_zstd_checksum)
                                            .on_click(move |checked, _, cx| {
                                                let res = c_zstd_ck.update(cx, |c, cx| {
                                                    c.set_require_zstd_checksum(*checked, cx)
                                                });
                                                err_zstd_ck.update(cx, |e, cx| {
                                                    *e = res.err();
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(
                                                "When unchecked, checksum-free .zst frames open read-only and display Integrity: structural only (no checksum).",
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("storage-clear-cache")
                                            .label(if cache_clearing {
                                                "Clearing Cache…"
                                            } else {
                                                "Clear Index Cache"
                                            })
                                            .small()
                                            .disabled(cache_clearing)
                                            .on_click(move |_, _, cx| {
                                                c_cache_clr.update(cx, |c, cx| {
                                                    c.start_clear_index_cache(cx);
                                                });
                                            }),
                                    )
                                    .when_some(cache_status, |row, res| {
                                        let (text, is_err) = match res {
                                            Ok(s) => (s, false),
                                            Err(e) => (e, true),
                                        };
                                        row.child(
                                            div()
                                                .id("storage-cache-status")
                                                .text_size(px(12.))
                                                .text_color(if is_err {
                                                    cx.theme().danger
                                                } else {
                                                    cx.theme().muted_foreground
                                                })
                                                .child(text),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .pt_1()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!(
                                        "Adaptive word wrap auto-disable threshold (current: {})",
                                        if wrap_threshold_bytes == 0 {
                                            "Never auto-disable".to_owned()
                                        } else {
                                            format_decimal_mb(wrap_threshold_bytes)
                                        }
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Files larger than this size auto-disable word wrap by default (0 disables auto-scale-back; default 300 MB)."),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Input::new(&wrap_input)
                                            .aria_label("Word wrap auto-disable threshold in MB")
                                            .small()
                                            .w(px(96.)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child("MB"),
                                    )
                                    .child(
                                        Button::new("storage-apply-wrap-threshold")
                                            .label("Apply")
                                            .small()
                                            .on_click(move |_, _, cx| {
                                                let raw = wrap_input_apply
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_owned();
                                                let parsed = raw.parse::<u64>();
                                                match parsed {
                                                    Ok(mb) if mb <= MAX_CONFIGURABLE_AUTO_DISABLE_MB => {
                                                        let bytes = mb.saturating_mul(1_000_000);
                                                        let res = c_wrap_apply.update(cx, |c, cx| {
                                                            c.set_word_wrap_auto_disable_bytes(bytes, cx)
                                                        });
                                                        match res {
                                                            Ok(()) => {
                                                                err_wrap.update(cx, |e, cx| {
                                                                    *e = None;
                                                                    cx.notify();
                                                                });
                                                                wrap_status_apply.update(cx, |s, cx| {
                                                                    *s = Some(if bytes == 0 {
                                                                        "Saved: never auto-disable.".into()
                                                                    } else {
                                                                        format!(
                                                                            "Saved: {}.",
                                                                            format_decimal_mb(bytes)
                                                                        )
                                                                    });
                                                                    cx.notify();
                                                                });
                                                            }
                                                            Err(err) => {
                                                                err_wrap.update(cx, |e, cx| {
                                                                    *e = Some(err);
                                                                    cx.notify();
                                                                });
                                                            }
                                                        }
                                                    }
                                                    _ => {
                                                        err_wrap.update(cx, |e, cx| {
                                                            *e = Some(format!(
                                                                "Enter a whole number of MB from 0 to {MAX_CONFIGURABLE_AUTO_DISABLE_MB}."
                                                            ));
                                                            cx.notify();
                                                        });
                                                    }
                                                }
                                            }),
                                    )
                                    .when_some(wrap_status_msg, |row, msg| {
                                        row.child(
                                            div()
                                                .id("storage-wrap-threshold-status")
                                                .text_size(px(12.))
                                                .text_color(cx.theme().muted_foreground)
                                                .child(msg),
                                        )
                                    }),
                            ),
                    )
                    .when_some(load_error.or(local_err), |el, msg| {
                        el.child(
                            div()
                                .id("storage-error")
                                .role(Role::Alert)
                                .text_size(px(12.))
                                .text_color(cx.theme().danger)
                                .child(msg),
                        )
                    });
                content.child(body)
            })
            .footer(
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .child(anchor_el.element())
                    .child(
                        Button::new("storage-close")
                            .label("Done")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

// =============================================================================
// 5. About Quarry Dialog
// =============================================================================

#[cfg(target_os = "macos")]
const QUARRY_BUNDLE_ID: &str = "io.github.danchamorro.quarry";
#[cfg(target_os = "macos")]
const MAX_INFO_PLIST_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BundleBuildInfo {
    pub version: Option<String>,
    pub release_tag: Option<String>,
    pub build: Option<String>,
    pub architecture: Option<String>,
    pub revision: Option<String>,
    pub source_status: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
fn unescape_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(any(target_os = "macos", test))]
fn plist_string_value(xml: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let (_, after_key) = xml.split_once(&needle)?;
    let trimmed = after_key.trim_start();
    let rest = trimmed.strip_prefix("<string>")?;
    let (value, _) = rest.split_once("</string>")?;
    let decoded = unescape_xml_entities(value.trim());
    (!decoded.is_empty()).then_some(decoded)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_info_plist(xml: &str, expected_bundle_id: &str) -> Option<BundleBuildInfo> {
    if plist_string_value(xml, "CFBundleIdentifier").as_deref() != Some(expected_bundle_id) {
        return None;
    }
    Some(BundleBuildInfo {
        version: plist_string_value(xml, "CFBundleShortVersionString"),
        release_tag: plist_string_value(xml, "QuarryReleaseTag"),
        build: plist_string_value(xml, "CFBundleVersion"),
        architecture: plist_string_value(xml, "QuarryArchitecture"),
        revision: plist_string_value(xml, "QuarryGitRevision"),
        source_status: plist_string_value(xml, "QuarrySourceStatus"),
    })
}

pub(crate) fn read_bundle_build_info() -> BundleBuildInfo {
    #[cfg(target_os = "macos")]
    {
        use std::io::Read;

        let Some(plist_path) = std::env::current_exe().ok().and_then(|exe| {
            exe.parent()
                .and_then(|p| p.parent())
                .map(|p| p.join("Info.plist"))
        }) else {
            return BundleBuildInfo::default();
        };
        let Ok(file) = quarry_core::open_regular_file_nofollow(&plist_path) else {
            return BundleBuildInfo::default();
        };
        let mut xml = String::new();
        if file
            .take(MAX_INFO_PLIST_BYTES.saturating_add(1))
            .read_to_string(&mut xml)
            .is_err()
            || xml.len() as u64 > MAX_INFO_PLIST_BYTES
        {
            return BundleBuildInfo::default();
        }
        parse_info_plist(&xml, QUARRY_BUNDLE_ID).unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        BundleBuildInfo::default()
    }
}

pub(crate) fn format_build_details(info: &BundleBuildInfo) -> String {
    let version = info
        .release_tag
        .as_deref()
        .map(|tag| tag.strip_prefix('v').unwrap_or(tag))
        .or(info.version.as_deref())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let arch = info
        .architecture
        .as_deref()
        .unwrap_or(std::env::consts::ARCH);
    format!(
        "Quarry {version}\nBuild: {}\nRevision: {}\nSource status: {}\nPlatform: {} / {}\nZero telemetry · Offline by default (optional signed update checks via updates.quarrycsv.com).",
        info.build.as_deref().unwrap_or("source build"),
        info.revision.as_deref().unwrap_or("not recorded"),
        info.source_status.as_deref().unwrap_or("not recorded"),
        std::env::consts::OS,
        arch,
    )
}

pub fn open_about_dialog(
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let copied = cx.new(|_| false);
    let build_info = read_bundle_build_info();
    let version = build_info
        .version
        .clone()
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let details = format_build_details(&build_info);
    let on_closed = std::rc::Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let details_copy = details.clone();
        let version_copy = version.clone();
        let copied_state = copied.clone();
        let copied_now = *copied.read(cx);
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();

        dialog
            .title("About Quarry")
            .w(px(460.))
            .overlay_closable(true)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("about-title")
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Quarry {version_copy}")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(cx.theme().muted_foreground)
                                .child("Fast, offline, privacy-first desktop workbench for massive delimited files."),
                        )
                        .child(
                            div()
                                .p_2()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(cx.theme().border)
                                .bg(cx.theme().secondary)
                                .text_size(px(11.))
                                .child(details_copy.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(cx.theme().muted_foreground)
                                .child("User Guide & Issues: https://github.com/danchamorro/quarry"),
                        ),
                )
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child({
                        let details_btn = details.clone();
                        Button::new("about-copy-details")
                            .label(if copied_now {
                                "Copied Build Details"
                            } else {
                                "Copy Build Details"
                            })
                            .small()
                            .on_click(move |_, _, cx| {
                                crate::bump_clipboard_generation(cx);
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    details_btn.clone(),
                                ));
                                copied_state.update(cx, |flag, cx| {
                                    *flag = true;
                                    cx.notify();
                                });
                            })
                    })
                    .child(anchor_el.element())
                    .child(
                        Button::new("about-close")
                            .label("Close")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

pub fn open_custom_themes_dialog(
    controller: Entity<WorkbenchController>,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(updated) = controller.update(cx, |c, cx| c.refresh_custom_themes(cx)) {
        crate::apply_resolved_theme(&updated, cx);
    }
    let on_closed = std::rc::Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_closed = on_closed.clone();
        let ctrl = controller.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();

        let (active_pref, active_label, palette, themes_dir_display, warning_text, entries) = {
            let c = ctrl.read(cx);
            let resolved = c.resolved_theme();
            let dir_display = c
                .custom_themes_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Unavailable".to_owned());
            (
                resolved.preference.clone(),
                resolved.source_label.clone(),
                resolved.palette,
                dir_display,
                c.theme_warning().map(str::to_owned),
                c.custom_themes().to_vec(),
            )
        };

        dialog
            .title("Custom Themes")
            .w(px(540.))
            .overlay_closable(true)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let c_sample = ctrl.clone();
                let c_import = ctrl.clone();
                let c_reload = ctrl.clone();
                let c_sys = ctrl.clone();
                let c_light = ctrl.clone();
                let c_dark = ctrl.clone();
                let c_omarchy = ctrl.clone();
                content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .id("custom-themes-active-label")
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("Active theme: {active_label}")),
                                )
                                .child(
                                    div()
                                        .id("custom-themes-dir-path")
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("Themes folder: {themes_dir_display}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Local .toml themes are validated against WCAG AA (>= 4.5:1 contrast). Invalid themes fall back to Light."),
                                ),
                        )
                        .when_some(warning_text.clone(), |col, msg| {
                            col.child(
                                div()
                                    .id("custom-themes-warning")
                                    .p_2()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .bg(rgb(palette.warning_fill.to_rgb_hex()))
                                    .text_color(rgb(palette.warning_text.to_rgb_hex()))
                                    .text_size(px(11.))
                                    .child(msg),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("custom-theme-create-sample")
                                        .label("Create Sample Theme")
                                        .small()
                                        .on_click(move |_, _, cx| {
                                            if let Ok(resolved) = c_sample.update(cx, |c, cx| {
                                                c.install_sample_custom_theme(cx)
                                            }) {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("custom-theme-import")
                                        .label("Import .toml…")
                                        .small()
                                        .on_click(move |_, _, cx| {
                                            let sel = cx.prompt_for_paths(PathPromptOptions {
                                                files: true,
                                                directories: false,
                                                multiple: false,
                                                prompt: Some(
                                                    "Select a custom theme (.toml) file".into(),
                                                ),
                                            });
                                            let c_import = c_import.clone();
                                            cx.spawn(async move |cx| {
                                                match sel.await {
                                                    Ok(Ok(Some(paths))) => {
                                                        if let Some(path) = paths.into_iter().next()
                                                        {
                                                            cx.update(|cx| {
                                                                if let Ok(resolved) =
                                                                    c_import.update(cx, |c, cx| {
                                                                        c.import_custom_theme(
                                                                            &path, cx,
                                                                        )
                                                                    })
                                                                {
                                                                    crate::apply_resolved_theme(
                                                                        &resolved, cx,
                                                                    );
                                                                    cx.refresh_windows();
                                                                }
                                                            });
                                                        }
                                                    }
                                                    Ok(Ok(None)) => {}
                                                    Ok(Err(error)) => {
                                                        cx.update(|cx| {
                                                            c_import.update(cx, |c, cx| {
                                                                c.set_theme_error(
                                                                    format!(
                                                                        "Could not open theme file picker: {error}"
                                                                    ),
                                                                    cx,
                                                                );
                                                            });
                                                        });
                                                    }
                                                    Err(_) => {}
                                                }
                                            })
                                            .detach();
                                        }),
                                )
                                .child(
                                    Button::new("custom-theme-reload")
                                        .label("Reload")
                                        .small()
                                        .on_click(move |_, _, cx| {
                                            if let Some(resolved) = c_reload
                                                .update(cx, |c, cx| c.refresh_custom_themes(cx))
                                            {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("custom-themes-list")
                                .flex()
                                .flex_col()
                                .gap_1()
                                .border_1()
                                .border_color(cx.theme().border)
                                .rounded(px(4.))
                                .p_2()
                                .min_h(px(96.))
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .when(entries.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(cx.theme().muted_foreground)
                                            .child("No custom .toml themes found yet. Click \"Create Sample Theme\" to generate tokyo-night.toml, or import an existing .toml file."),
                                    )
                                })
                                .children(entries.iter().enumerate().map(|(ix, entry)| {
                                    let is_active = active_pref.custom_id() == Some(entry.id.as_str());
                                    let valid = entry.error.is_none();
                                    let c_apply = ctrl.clone();
                                    let id_for_apply = entry.id.clone();
                                    let mode_badge = match entry.appearance {
                                        Some(ThemeAppearance::Dark) => "Dark",
                                        Some(ThemeAppearance::Light) => "Light",
                                        None => "Invalid",
                                    };
                                    let btn_label = if is_active && valid {
                                        "Active"
                                    } else if valid {
                                        "Apply"
                                    } else {
                                        "Invalid"
                                    };
                                    div()
                                        .id(("custom-theme-row", ix))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.))
                                        .when(is_active, |row| row.bg(cx.theme().secondary))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .text_size(px(12.))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .truncate()
                                                                .child(entry.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(10.))
                                                                .text_color(cx.theme().muted_foreground)
                                                                .child(format!(
                                                                    "{}.toml · {mode_badge}",
                                                                    entry.id
                                                                )),
                                                        ),
                                                )
                                                .when_some(entry.error.clone(), |col, err| {
                                                    col.child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(rgb(
                                                                palette.error_text.to_rgb_hex(),
                                                            ))
                                                            .child(err),
                                                    )
                                                }),
                                        )
                                        .child(
                                            Button::new(("custom-theme-apply", ix))
                                                .label(btn_label)
                                                .small()
                                                .disabled(!valid || is_active)
                                                .on_click(move |_, _, cx| {
                                                    if let Ok(resolved) =
                                                        c_apply.update(cx, |c, cx| {
                                                            c.set_theme_preference(
                                                                ThemePreference::Custom(
                                                                    id_for_apply.clone(),
                                                                ),
                                                                cx,
                                                            )
                                                        })
                                                    {
                                                        crate::apply_resolved_theme(&resolved, cx);
                                                        cx.refresh_windows();
                                                    }
                                                }),
                                        )
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Built-in:"),
                                )
                                .child(
                                    Button::new("custom-theme-builtin-system")
                                        .label("System")
                                        .xsmall()
                                        .when(active_pref == ThemePreference::System, |b| b.primary())
                                        .on_click(move |_, _, cx| {
                                            if let Ok(resolved) = c_sys.update(cx, |c, cx| {
                                                c.set_theme_preference(ThemePreference::System, cx)
                                            }) {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("custom-theme-builtin-light")
                                        .label("Light")
                                        .xsmall()
                                        .when(active_pref == ThemePreference::Light, |b| b.primary())
                                        .on_click(move |_, _, cx| {
                                            if let Ok(resolved) = c_light.update(cx, |c, cx| {
                                                c.set_theme_preference(ThemePreference::Light, cx)
                                            }) {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("custom-theme-builtin-dark")
                                        .label("Dark")
                                        .xsmall()
                                        .when(active_pref == ThemePreference::Dark, |b| b.primary())
                                        .on_click(move |_, _, cx| {
                                            if let Ok(resolved) = c_dark.update(cx, |c, cx| {
                                                c.set_theme_preference(ThemePreference::Dark, cx)
                                            }) {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("custom-theme-builtin-omarchy")
                                        .label("Omarchy")
                                        .xsmall()
                                        .when(active_pref == ThemePreference::Omarchy, |b| b.primary())
                                        .on_click(move |_, _, cx| {
                                            if let Ok(resolved) = c_omarchy.update(cx, |c, cx| {
                                                c.set_theme_preference(ThemePreference::Omarchy, cx)
                                            }) {
                                                crate::apply_resolved_theme(&resolved, cx);
                                                cx.refresh_windows();
                                            }
                                        }),
                                ),
                        ),
                )
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(anchor_el.element())
                    .child(
                        Button::new("custom-themes-close")
                            .label("Close")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}

pub fn open_keybindings_dialog(
    controller: Entity<WorkbenchController>,
    on_keymap_applied: impl Fn(&quarry_workbench::ResolvedKeymap, &mut App) + 'static,
    on_closed: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let status_note: Entity<Option<String>> = cx.new(|_| None);
    let on_keymap_applied = std::rc::Rc::new(on_keymap_applied);
    let on_closed = std::rc::Rc::new(on_closed);
    let anchor = DialogAnchor::new(cx);

    open_menu_dialog(window, cx, move |dialog, _, cx| {
        let on_keymap_applied = on_keymap_applied.clone();
        let on_closed = on_closed.clone();
        let ctrl = controller.clone();
        let status_entity = status_note.clone();
        let anchor_el = anchor.clone();
        let anchor_close = anchor.clone();
        let is_macos = cfg!(target_os = "macos");

        let (active_label, path_display, path_raw, warning_text, palette, entries) = {
            let c = ctrl.read(cx);
            let resolved = c.resolved_keymap();
            let raw = c.keymap_path().map(|p| p.display().to_string());
            let display = raw.clone().unwrap_or_else(|| "Unavailable".to_owned());
            (
                resolved.source_label.clone(),
                display,
                raw,
                c.keymap_warning().map(str::to_owned),
                c.active_palette(),
                resolved.entries.clone(),
            )
        };
        let note_text = status_entity.read(cx).clone();

        dialog
            .title("Keybindings")
            .w(px(600.))
            .overlay_closable(true)
            .close_button(true)
            .keyboard(true)
            .content(move |content, _, cx| {
                let c_sample = ctrl.clone();
                let c_reload = ctrl.clone();
                let on_applied_sample = on_keymap_applied.clone();
                let on_applied_reload = on_keymap_applied.clone();
                let status_sample = status_entity.clone();
                let status_reload = status_entity.clone();
                let status_copy = status_entity.clone();
                let path_for_copy = path_raw.clone();

                content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .id("keybindings-active-label")
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("Active keymap: {active_label}")),
                                )
                                .child(
                                    div()
                                        .id("keybindings-file-path")
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("Keymap file: {path_display}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Edit [bindings] in keymap.toml and click Reload. OS-reserved shortcuts and conflicts safely fall back to defaults."),
                                ),
                        )
                        .when_some(warning_text.clone(), |col, msg| {
                            col.child(
                                div()
                                    .id("keybindings-warning")
                                    .role(Role::Alert)
                                    .p_2()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .bg(rgb(palette.warning_fill.to_rgb_hex()))
                                    .text_color(rgb(palette.warning_text.to_rgb_hex()))
                                    .text_size(px(11.))
                                    .child(msg),
                            )
                        })
                        .when_some(note_text.clone(), |col, msg| {
                            col.child(
                                div()
                                    .id("keybindings-status-note")
                                    .role(Role::Status)
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(msg),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("keybindings-create-sample")
                                        .label("Create Sample Keymap")
                                        .small()
                                        .on_click(move |_, _, cx| {
                                            match c_sample
                                                .update(cx, |c, cx| c.install_sample_keymap(cx))
                                            {
                                                Ok((created, resolved)) => {
                                                    on_applied_sample(&resolved, cx);
                                                    status_sample.update(cx, |note, cx| {
                                                        *note = Some(if created {
                                                            "Created sample keymap.toml.".to_owned()
                                                        } else {
                                                            "keymap.toml already exists — reloaded."
                                                                .to_owned()
                                                        });
                                                        cx.notify();
                                                    });
                                                    cx.refresh_windows();
                                                }
                                                Err(_) => {
                                                    status_sample.update(cx, |note, cx| {
                                                        *note = None;
                                                        cx.notify();
                                                    });
                                                    cx.refresh_windows();
                                                }
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("keybindings-reload")
                                        .label("Reload")
                                        .small()
                                        .on_click(move |_, _, cx| {
                                            let resolved = c_reload
                                                .update(cx, |c, cx| c.reload_keymap(cx));
                                            on_applied_reload(&resolved, cx);
                                            status_reload.update(cx, |note, cx| {
                                                *note = if resolved.warning.is_none() {
                                                    Some(format!(
                                                        "Reloaded: {}.",
                                                        resolved.source_label
                                                    ))
                                                } else {
                                                    None
                                                };
                                                cx.notify();
                                            });
                                            cx.refresh_windows();
                                        }),
                                )
                                .when_some(path_for_copy, |row, copy_path| {
                                    row.child(
                                        Button::new("keybindings-copy-path")
                                            .label("Copy Path")
                                            .small()
                                            .on_click(move |_, _, cx| {
                                                crate::bump_clipboard_generation(cx);
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_path.clone(),
                                                ));
                                                status_copy.update(cx, |note, cx| {
                                                    *note = Some(
                                                        "Copied keymap.toml path to clipboard."
                                                            .to_owned(),
                                                    );
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("keybindings-list")
                                .flex()
                                .flex_col()
                                .gap_1()
                                .border_1()
                                .border_color(cx.theme().border)
                                .rounded(px(4.))
                                .p_2()
                                .min_h(px(140.))
                                .max_h(px(280.))
                                .overflow_y_scroll()
                                .children(entries.iter().enumerate().map(|(ix, entry)| {
                                    let active = entry
                                        .active_display(is_macos)
                                        .unwrap_or_else(|| "Unbound".to_owned());
                                    let default_hint = entry.overridden.then(|| {
                                        format!(
                                            "default: {}",
                                            entry
                                                .default_display(is_macos)
                                                .unwrap_or_else(|| "Unbound".to_owned())
                                        )
                                    });
                                    div()
                                        .id(("keybinding-row", ix))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.))
                                        .when(entry.overridden, |row| row.bg(cx.theme().secondary))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_size(px(10.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .w(px(52.))
                                                        .flex_shrink_0()
                                                        .child(entry.action.category()),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_size(px(12.))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .truncate()
                                                                .child(entry.action.label()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(10.))
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(entry.action.id()),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .flex_shrink_0()
                                                .when_some(default_hint, |col, hint| {
                                                    col.child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child(hint),
                                                    )
                                                })
                                                .when(entry.overridden, |col| {
                                                    col.child(
                                                        div()
                                                            .px_1()
                                                            .rounded(px(3.))
                                                            .bg(cx.theme().accent)
                                                            .text_color(cx.theme().accent_foreground)
                                                            .text_size(px(10.))
                                                            .child("Custom"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded(px(3.))
                                                        .border_1()
                                                        .border_color(cx.theme().border)
                                                        .text_size(px(11.))
                                                        .text_color(if entry.is_unbound() {
                                                            cx.theme().muted_foreground
                                                        } else {
                                                            cx.theme().foreground
                                                        })
                                                        .child(active),
                                                ),
                                        )
                                })),
                        ),
                )
            })
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(anchor_el.element())
                    .child(
                        Button::new("keybindings-close")
                            .label("Close")
                            .primary()
                            .small()
                            .on_click(move |_, window, cx| {
                                anchor_close.cancel(window, cx);
                            }),
                    ),
            )
            .on_close(move |_, window, cx| {
                on_closed(window, cx);
            })
    });
}
