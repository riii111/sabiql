use std::path::PathBuf;
use std::sync::Arc;

use crate::domain::connection::ServiceEntry;

#[derive(Debug, Clone, thiserror::Error)]
#[error("Failed to read {path}: {source}", path = path.display())]
pub struct ServiceFileError {
    pub path: PathBuf,
    #[source]
    pub source: Arc<std::io::Error>,
}

pub struct ServiceFileContents {
    pub entries: Vec<ServiceEntry>,
    pub warning: Option<ServiceFileError>,
}

pub trait PgServiceEntryReader: Send + Sync {
    fn read_services(&self) -> Result<ServiceFileContents, ServiceFileError>;
}
