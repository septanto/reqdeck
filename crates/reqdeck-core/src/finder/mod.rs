mod index;
mod workspace;

pub use index::{IndexedRequest, RequestIndex, RequestIndexSnapshot};
pub use workspace::{
    FileEntry, FinderItem, FinderMatch, FinderScope, MatchHighlights, RequestEntry, RequestTarget,
    WorkspaceFinder, resolve_request_block,
};

pub const MAX_RESULTS: usize = 200;
