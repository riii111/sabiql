use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::OnceCell;

use crate::domain::connection::ConnectionEndpoint;
use crate::domain::{QueryResult, WriteExecutionResult};

use super::{AccessMode, DbOperationError};

/// Pages of the same table and catalog revision share the resolved ordering.
#[derive(Debug, Clone)]
pub struct PreviewPage {
    pub limit: usize,
    pub offset: usize,
    pub order_columns: Arc<OnceCell<Vec<String>>>,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait QueryExecutor: Send + Sync {
    async fn execute_preview(
        &self,
        endpoint: &ConnectionEndpoint,
        schema: &str,
        table: &str,
        page: PreviewPage,
    ) -> Result<QueryResult, DbOperationError>;

    async fn execute_adhoc(
        &self,
        endpoint: &ConnectionEndpoint,
        query: &str,
        access_mode: AccessMode,
    ) -> Result<QueryResult, DbOperationError>;

    async fn execute_write(
        &self,
        endpoint: &ConnectionEndpoint,
        query: &str,
        access_mode: AccessMode,
    ) -> Result<WriteExecutionResult, DbOperationError>;
}
