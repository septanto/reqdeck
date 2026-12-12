use super::{BlockId, BlocksInserted, FileCardState, RenameState};
use posterman_core::{
    auth::{self, AuthConfig},
    parser::{self, Document},
};

pub(super) struct ApplyEditsOutcome {
    pub buffer_mutated: bool,
    pub blocks_inserted: Option<BlocksInserted>,
    pub renamed_block: Option<usize>,
}

pub(super) enum PendingEdit {
    Preamble {
        new_preamble: String,
    },
    BlockRaw {
        block_id: BlockId,
        new_body: String,
    },
    SetMethod {
        block_id: BlockId,
        method: String,
    },
    SetUrl {
        block_id: BlockId,
        url: String,
    },
    SetHeader {
        block_id: BlockId,
        header_index: usize,
        name: String,
        value: String,
    },
    AddHeader {
        block_id: BlockId,
        name: String,
        value: String,
    },
    RemoveHeader {
        block_id: BlockId,
        header_index: usize,
    },
    SetBody {
        block_id: BlockId,
        new_body: String,
    },
    ApplyAuth {
        block_id: BlockId,
        previous: Option<AuthConfig>,
        next: Option<AuthConfig>,
    },
    Append,
}

fn adjust_header_index(
    removed: &[(BlockId, usize)],
    block_id: BlockId,
    orig_header_index: usize,
) -> Option<usize> {
    let mut shifted = orig_header_index;
    for &(bid, rem_idx) in removed {
        if bid != block_id {
            continue;
        }
        if orig_header_index == rem_idx {
            return None;
        }
        if orig_header_index > rem_idx {
            shifted = shifted.saturating_sub(1);
        }
    }
    Some(shifted)
}

pub(super) fn apply_pending_edits(
    text: &mut String,
    doc: &Document,
    file_state: &mut FileCardState,
    pending_edits: Vec<PendingEdit>,
    mut committed_rename: Option<(BlockId, String)>,
    renaming: &mut Option<RenameState>,
    pending_focus_block: &mut Option<BlockId>,
) -> ApplyEditsOutcome {
    let mut blocks_inserted = None;
    let mut renamed_block = None;
    let mut buffer_mutated = false;
    let mut current_doc: Option<Document> = None;
    let mut removed_headers: Vec<(BlockId, usize)> = Vec::new();
    let mut edits_iter = pending_edits.into_iter().peekable();

    while let Some(edit) = edits_iter.next() {
        let active_doc = current_doc.as_ref().unwrap_or(doc);
        let mut mutated = false;
        match edit {
            PendingEdit::Preamble { new_preamble } => {
                if let Some(preamble) = &active_doc.preamble {
                    let old_count = active_doc.blocks.len();
                    parser::replace_preamble(text, preamble, &new_preamble);
                    let parsed = parser::parse_document(text);
                    if parsed.blocks.len() > old_count {
                        let delta = parsed.blocks.len() - old_count;
                        file_state.on_blocks_prepended(delta);
                        blocks_inserted = Some(BlocksInserted {
                            after_index: None,
                            delta,
                        });
                        *renaming = None;
                    }
                    current_doc = Some(parsed);
                    buffer_mutated = true;
                    continue;
                }
            }
            PendingEdit::BlockRaw { block_id, new_body } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                {
                    let old_count = active_doc.blocks.len();
                    parser::replace_block_body(text, block, &new_body);
                    let parsed = parser::parse_document(text);
                    if parsed.blocks.len() > old_count {
                        let delta = parsed.blocks.len() - old_count;
                        file_state.on_blocks_inserted(index, delta);
                        blocks_inserted = Some(BlocksInserted {
                            after_index: Some(index),
                            delta,
                        });
                        *renaming = None;
                    }
                    current_doc = Some(parsed);
                    buffer_mutated = true;
                    continue;
                }
            }
            PendingEdit::SetMethod { block_id, method } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_method(text, block, &method)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetUrl { block_id, url } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_url(text, block, &url)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetHeader {
                block_id,
                header_index,
                name,
                value,
            } => {
                if let Some(adj_header_index) =
                    adjust_header_index(&removed_headers, block_id, header_index)
                    && let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_header(text, block, adj_header_index, &name, &value)
                {
                    mutated = true;
                }
            }
            PendingEdit::AddHeader {
                block_id,
                name,
                value,
            } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::add_request_header(text, block, &name, &value)
                {
                    mutated = true;
                }
            }
            PendingEdit::RemoveHeader {
                block_id,
                header_index,
            } => {
                if let Some(adj_header_index) =
                    adjust_header_index(&removed_headers, block_id, header_index)
                    && let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::remove_request_header(text, block, adj_header_index)
                {
                    removed_headers.push((block_id, header_index));
                    mutated = true;
                }
            }
            PendingEdit::SetBody { block_id, new_body } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                {
                    let old_count = active_doc.blocks.len();
                    if parser::set_request_body(text, block, &new_body) {
                        let parsed = parser::parse_document(text);
                        if parsed.blocks.len() > old_count {
                            let delta = parsed.blocks.len() - old_count;
                            file_state.on_blocks_inserted(index, delta);
                            blocks_inserted = Some(BlocksInserted {
                                after_index: Some(index),
                                delta,
                            });
                            *renaming = None;
                        }
                        current_doc = Some(parsed);
                        buffer_mutated = true;
                        continue;
                    }
                }
            }
            PendingEdit::ApplyAuth {
                block_id,
                previous,
                next,
            } => {
                if let Some(index) = file_state.index_of(block_id)
                    && let Some(block) = active_doc.blocks.get(index)
                    && auth::apply_auth(text, block, previous.as_ref(), next.as_ref())
                {
                    mutated = true;
                }
            }
            PendingEdit::Append => {
                if let Some((rename_id, new_name)) = committed_rename.take()
                    && let Some(index) = file_state.index_of(rename_id)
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

    if let Some((rename_id, new_name)) = committed_rename
        && let Some(index) = file_state.index_of(rename_id)
    {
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

    ApplyEditsOutcome {
        buffer_mutated,
        blocks_inserted,
        renamed_block,
    }
}
