mod tui_adapter;

pub use tui_adapter::TuiAdapter;

#[cfg(feature = "test-support")]
pub use tui_adapter::test_support;
