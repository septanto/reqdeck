use super::{BlockId, FileCardState, RenameState};
use posterman_core::parser::{self, Document};

pub(super) enum PendingEdit {
    Preamble {
        new_preamble: String,
    },
    BlockRaw {
        index: usize,
        new_body: String,
    },
    SetMethod {
        index: usize,
        method: String,
    },
    SetUrl {
        index: usize,
        url: String,
    },
    SetHeader {
        index: usize,
        header_index: usize,
        name: String,
        value: String,
    },
    AddHeader {
        index: usize,
        name: String,
        value: String,
    },
    RemoveHeader {
        index: usize,
        header_index: usize,
    },
    SetBody {
        index: usize,
        new_body: String,
    },
    Append,
}

pub(super) fn apply_pending_edits(
    text: &mut String,
    doc: &Document,
    file_state: &mut FileCardState,
    pending_edits: Vec<PendingEdit>,
    mut committed_rename: Option<(usize, String)>,
    renaming: &mut Option<RenameState>,
    pending_focus_block: &mut Option<BlockId>,
) -> (bool, Option<(usize, usize)>, Option<usize>) {
    let mut blocks_inserted = None;
    let mut renamed_block = None;
    let mut buffer_mutated = false;
    let mut current_doc: Option<Document> = None;
    let mut edits_iter = pending_edits.into_iter().peekable();

    while let Some(edit) = edits_iter.next() {
        let active_doc = current_doc.as_ref().unwrap_or(doc);
        let mut mutated = false;
        match edit {
            PendingEdit::Preamble { new_preamble } => {
                if let Some(preamble) = &active_doc.preamble {
                    parser::replace_preamble(text, preamble, &new_preamble);
                    mutated = true;
                }
            }
            PendingEdit::BlockRaw { index, new_body } => {
                if let Some(block) = active_doc.blocks.get(index) {
                    let old_count = active_doc.blocks.len();
                    parser::replace_block_body(text, block, &new_body);
                    let parsed = parser::parse_document(text);
                    if parsed.blocks.len() > old_count {
                        let delta = parsed.blocks.len() - old_count;
                        file_state.on_blocks_inserted(index, delta);
                        blocks_inserted = Some((index, delta));
                        *renaming = None;
                    }
                    current_doc = Some(parsed);
                    buffer_mutated = true;
                    continue;
                }
            }
            PendingEdit::SetMethod { index, method } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_method(text, block, &method)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetUrl { index, url } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_url(text, block, &url)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetHeader {
                index,
                header_index,
                name,
                value,
            } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_header(text, block, header_index, &name, &value)
                {
                    mutated = true;
                }
            }
            PendingEdit::AddHeader { index, name, value } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::add_request_header(text, block, &name, &value)
                {
                    mutated = true;
                }
            }
            PendingEdit::RemoveHeader {
                index,
                header_index,
            } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::remove_request_header(text, block, header_index)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetBody { index, new_body } => {
                if let Some(block) = active_doc.blocks.get(index) {
                    let old_count = active_doc.blocks.len();
                    if parser::set_request_body(text, block, &new_body) {
                        let parsed = parser::parse_document(text);
                        if parsed.blocks.len() > old_count {
                            let delta = parsed.blocks.len() - old_count;
                            file_state.on_blocks_inserted(index, delta);
                            blocks_inserted = Some((index, delta));
                            *renaming = None;
                        }
                        current_doc = Some(parsed);
                        buffer_mutated = true;
                        continue;
                    }
                }
            }
            PendingEdit::Append => {
                if let Some((index, new_name)) = committed_rename.take()
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::rename_block(text, block, &new_name)
                {
                    renamed_block = Some(index);
                }
                let new_idx = parser::append_request(text, "New request");
                file_state.filter.clear();
                file_state.raw_fallback = false;
                let new_id = file_state.ensure_id(new_idx);
                file_state.set_id_expanded(new_id, true);
                file_state.set_active_id(Some(new_id));
                *pending_focus_block = Some(new_id);
                mutated = true;
            }
        }
        if mutated {
            buffer_mutated = true;
            if edits_iter.peek().is_some() {
                current_doc = Some(parser::parse_document(text));
            }
        }
    }

    if let Some((index, new_name)) = committed_rename {
        let changed = if buffer_mutated {
            let fresh = parser::parse_document(text);
            fresh
                .blocks
                .get(index)
                .is_some_and(|block| parser::rename_block(text, block, &new_name))
        } else {
            doc.blocks
                .get(index)
                .is_some_and(|block| parser::rename_block(text, block, &new_name))
        };
        if changed {
            renamed_block = Some(index);
            buffer_mutated = true;
        }
    }

    (buffer_mutated, blocks_inserted, renamed_block)
}
