use crate::file_ops::{DirTicket, FileTicket};
use std::path::{Path, PathBuf};

pub enum FileOperation {
    Create,
    CreateDir,
    Rename(FileTicket),
    RenameDir(DirTicket),
    Delete(FileTicket),
    DeleteDir(DirTicket),
}

pub enum DialogAction {
    Apply(PathBuf),
    Cancel,
}

pub struct FileDialog {
    pub operation: FileOperation,
    pub path: String,
    pub error: Option<String>,
}

impl FileDialog {
    pub fn create(parent: &Path) -> Self {
        Self {
            operation: FileOperation::Create,
            path: parent.join("new.http").display().to_string(),
            error: None,
        }
    }

    pub fn create_dir(parent: &Path) -> Self {
        Self {
            operation: FileOperation::CreateDir,
            path: parent.join("new-folder").display().to_string(),
            error: None,
        }
    }

    pub fn rename(ticket: FileTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::Rename(ticket),
            error: None,
        }
    }

    pub fn delete(ticket: FileTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::Delete(ticket),
            error: None,
        }
    }

    pub fn rename_dir(ticket: DirTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::RenameDir(ticket),
            error: None,
        }
    }

    pub fn delete_dir(ticket: DirTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::DeleteDir(ticket),
            error: None,
        }
    }

    pub fn is_delete(&self) -> bool {
        matches!(
            self.operation,
            FileOperation::Delete(_) | FileOperation::DeleteDir(_)
        )
    }
}
