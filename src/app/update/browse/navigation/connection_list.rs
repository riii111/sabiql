use crate::model::connection::list::ProfileLoadPurpose;
use crate::update::connection::selector::load_selected_profile;
use std::sync::Arc;

use crate::cmd::effect::Effect;
use crate::domain::connection::ConnectionEndpoint;
use crate::model::app_state::AppState;
use crate::model::shared::input_mode::InputMode;
use crate::update::action::{ConnectionTarget, ConnectionsLoadedPayload, ListMotion};
use crate::update::connection::lifecycle::switch_connection;

pub(in crate::update) fn list_select_connection_list(
    state: &mut AppState,
    motion: ListMotion,
) -> Vec<Effect> {
    match motion {
        ListMotion::Next => {
            let len = state.connection_list_items().len();
            let next = state.ui.connection_list_selected() + 1;
            if next < len {
                state.ui.set_connection_list_selection(Some(next));
            }
        }
        ListMotion::Previous => {
            if state.ui.connection_list_selected() > 0 {
                state
                    .ui
                    .set_connection_list_selection(Some(state.ui.connection_list_selected() - 1));
            }
        }
    }
    vec![]
}

pub(in crate::update) fn connections_loaded(
    state: &mut AppState,
    payload: ConnectionsLoadedPayload,
) -> Vec<Effect> {
    let ConnectionsLoadedPayload {
        profiles,
        services,
        profile_load_warning,
        service_load_warning,
    } = payload;
    if let Some(warning) = profile_load_warning {
        state.set_service_entries(services);
        state.messages.set_error(warning);
    } else {
        let mut sorted = profiles;
        sorted.sort_by_key(|p| p.display_name().to_lowercase());
        state.set_connections_and_services(sorted, services);
    }
    if let Some(warning) = service_load_warning {
        state.messages.set_error(warning);
    }

    let list_len = state.connection_list_items().len();
    if list_len == 0 {
        state.ui.set_connection_list_selection(Some(0));
    } else if state.ui.connection_list_selected() >= list_len {
        state
            .ui
            .set_connection_list_selection(Some(list_len.saturating_sub(1)));
    } else {
        state
            .ui
            .set_connection_list_selection(Some(state.ui.connection_list_selected()));
    }
    vec![]
}

pub(in crate::update) fn confirm_connection_selection(state: &mut AppState) -> Vec<Effect> {
    use crate::model::connection::list::ConnectionListItem;
    let selected_idx = state.ui.connection_list_selected();

    let target =
        match state.connection_list_items().get(selected_idx) {
            Some(ConnectionListItem::Profile(i)) => {
                if state.connections().get(*i).is_some_and(|profile| {
                    state.session.active_connection_id() != Some(&profile.id)
                }) {
                    return load_selected_profile(state, ProfileLoadPurpose::Connect);
                }
                None
            }
            Some(ConnectionListItem::Service(i)) => {
                state
                    .service_entries()
                    .get(*i)
                    .map(|entry| ConnectionTarget {
                        id: entry.connection_id(),
                        name: entry.display_name().to_owned(),
                        endpoint: Arc::new(ConnectionEndpoint::from(entry)),
                    })
            }
            _ => None,
        };

    state.modal.set_mode(InputMode::Normal);

    match target {
        Some(target) => switch_connection(state, target),
        None => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::connection::{
        ConnectionId, ConnectionProfile, MySqlSslMode, PostgresEndpoint, ServiceEntry, SslMode,
    };
    use crate::test_support::endpoint;
    use crate::update::action::{Action, ListTarget};
    use crate::update::reducer::route;
    use std::time::Instant;

    fn create_test_profile(name: &str) -> ConnectionProfile {
        ConnectionProfile::new_postgres(
            name,
            "localhost",
            5432,
            "test",
            "user",
            "pass",
            SslMode::Prefer,
        )
        .unwrap()
    }

    #[test]
    fn failed_profile_reload_preserves_existing_connections_and_selection() {
        let mut state = AppState::new("test".into());
        let profile = create_test_profile("saved");
        state.set_connections(vec![profile.clone()]);
        state.ui.set_connection_list_selection(Some(0));

        route(
            &mut state,
            Action::ConnectionsLoaded(ConnectionsLoadedPayload {
                profiles: vec![],
                services: vec![],
                profile_load_warning: Some(
                    "OS password storage unavailable; settings preserved".into(),
                ),
                service_load_warning: None,
            }),
            Instant::now(),
        );

        assert_eq!(state.connections(), &[profile]);
        assert_eq!(state.ui.connection_list_selected(), 0);
    }

    mod connection_list_navigation {
        use super::*;

        fn setup_profiles(state: &mut AppState, count: usize) {
            let names: Vec<String> = (1..=count).map(|i| format!("conn{i}")).collect();
            let profiles = names.iter().map(|n| create_test_profile(n)).collect();
            state.set_connections(profiles);
        }

        #[test]
        fn select_next_increments_selection() {
            let mut state = AppState::new("test".to_string());
            setup_profiles(&mut state, 3);
            state.ui.set_connection_list_selection(Some(0));

            route(
                &mut state,
                Action::ListSelect {
                    target: ListTarget::ConnectionList,
                    motion: ListMotion::Next,
                },
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 1);
        }

        #[test]
        fn select_next_stops_at_last() {
            let mut state = AppState::new("test".to_string());
            setup_profiles(&mut state, 2);
            state.ui.set_connection_list_selection(Some(1));

            route(
                &mut state,
                Action::ListSelect {
                    target: ListTarget::ConnectionList,
                    motion: ListMotion::Next,
                },
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 1);
        }

        #[test]
        fn select_previous_decrements_selection() {
            let mut state = AppState::new("test".to_string());
            setup_profiles(&mut state, 2);
            state.ui.set_connection_list_selection(Some(1));

            route(
                &mut state,
                Action::ListSelect {
                    target: ListTarget::ConnectionList,
                    motion: ListMotion::Previous,
                },
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 0);
        }

        #[test]
        fn select_previous_stops_at_first() {
            let mut state = AppState::new("test".to_string());
            setup_profiles(&mut state, 1);
            state.ui.set_connection_list_selection(Some(0));

            route(
                &mut state,
                Action::ListSelect {
                    target: ListTarget::ConnectionList,
                    motion: ListMotion::Previous,
                },
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 0);
        }
    }

    mod connections_loaded {
        use super::*;

        #[test]
        fn sorts_connections_by_name_case_insensitive() {
            let mut state = AppState::new("test".to_string());
            let profiles = vec![
                create_test_profile("Zebra"),
                create_test_profile("alpha"),
                create_test_profile("Beta"),
            ];

            route(
                &mut state,
                Action::ConnectionsLoaded(ConnectionsLoadedPayload {
                    profiles,
                    services: vec![],
                    profile_load_warning: None,
                    service_load_warning: None,
                }),
                Instant::now(),
            );

            assert_eq!(state.connections()[0].display_name(), "alpha");
            assert_eq!(state.connections()[1].display_name(), "Beta");
            assert_eq!(state.connections()[2].display_name(), "Zebra");
        }

        #[test]
        fn initializes_selection_when_not_empty() {
            let mut state = AppState::new("test".to_string());
            let profiles = vec![create_test_profile("conn1")];

            route(
                &mut state,
                Action::ConnectionsLoaded(ConnectionsLoadedPayload {
                    profiles,
                    services: vec![],
                    profile_load_warning: None,
                    service_load_warning: None,
                }),
                Instant::now(),
            );

            assert_eq!(state.ui.connection_list_selected(), 0);
        }

        #[test]
        fn stores_service_file_path_in_app_state() {
            let mut state = AppState::new("test".to_string());
            let path = std::path::PathBuf::from("/etc/pg_service.conf");

            route(
                &mut state,
                Action::ConnectionsLoaded(ConnectionsLoadedPayload {
                    profiles: vec![],
                    services: vec![ServiceEntry {
                        service_name: "system".into(),
                        source_path: path.clone(),
                    }],
                    profile_load_warning: None,
                    service_load_warning: None,
                }),
                Instant::now(),
            );

            assert_eq!(state.service_entries()[0].source_path, path);
        }

        #[test]
        fn service_load_warning_sets_error_message() {
            let mut state = AppState::new("test".to_string());

            route(
                &mut state,
                Action::ConnectionsLoaded(ConnectionsLoadedPayload {
                    profiles: vec![],
                    services: vec![],
                    profile_load_warning: None,
                    service_load_warning: Some("parse error at line 5".to_string()),
                }),
                Instant::now(),
            );

            assert!(state.messages.last_error().is_some());
        }
    }

    mod confirm_connection_selection {
        use super::*;
        use crate::ports::outbound::connection_store::StoredProfile;

        fn create_test_profile_with_id(name: &str, id: ConnectionId) -> ConnectionProfile {
            ConnectionProfile::with_id_postgres(
                id,
                name,
                "localhost",
                5432,
                "test",
                "user",
                "pass",
                SslMode::Prefer,
            )
            .unwrap()
        }

        fn finish_selected_lookup(state: &mut AppState, effects: &[Effect]) -> Vec<Effect> {
            let [Effect::LoadConnectionProfile { id, run_id }] = effects else {
                panic!("expected a profile lookup")
            };
            let profile = state
                .connections()
                .iter()
                .find(|p| &p.id == id)
                .unwrap()
                .clone();
            route(
                state,
                Action::ConnectionProfileLoaded {
                    run_id: *run_id,
                    outcome: Ok(Box::new(StoredProfile {
                        profile,
                        credential_revision: None,
                        password_read_failure: None,
                    })),
                },
                Instant::now(),
            )
        }

        #[test]
        fn service_entry_switches_to_service_endpoint() {
            let mut state = AppState::new("test".to_string());
            state.set_service_entries(vec![ServiceEntry {
                source_path: "/etc/pg_service.conf".into(),
                service_name: "analytics".to_string(),
            }]);
            let expected_id = state.service_entries()[0].connection_id();
            state.ui.set_connection_list_selection(Some(0));

            let effects = route(
                &mut state,
                Action::ConfirmConnectionSelection,
                Instant::now(),
            );

            assert_eq!(state.session.active_connection_id(), Some(&expected_id));
            assert_eq!(state.session.active_connection_name(), Some("analytics"));
            assert!(matches!(
                effects.as_slice(),
                [Effect::CancelTrackedTasks, Effect::FetchMetadata { endpoint, .. }]
                    if **endpoint
                        == ConnectionEndpoint::PostgreSQL(PostgresEndpoint::Service(
                            "analytics".to_string()
                        ))
            ));
        }

        #[test]
        fn mysql_profile_without_database_keeps_current_tasks() {
            let mut state = AppState::new("test".to_string());
            let active_id = ConnectionId::new();
            let mysql = ConnectionProfile::new_mysql(
                "mysql",
                "localhost",
                3306,
                None,
                "user",
                "password",
                MySqlSslMode::Required,
            )
            .unwrap();
            state.set_connections(vec![
                create_test_profile_with_id("active", active_id.clone()),
                mysql,
            ]);
            state.session.activate_connection(
                &active_id,
                "active",
                &endpoint::postgres("postgres://localhost/test"),
            );
            state.modal.set_mode(InputMode::ConnectionSelector);
            state.ui.set_connection_list_selection(Some(1));

            let effects = route(
                &mut state,
                Action::ConfirmConnectionSelection,
                Instant::now(),
            );

            let effects = finish_selected_lookup(&mut state, &effects);
            assert!(effects.is_empty());
            assert_eq!(state.session.active_connection_id(), Some(&active_id));
            assert_eq!(
                state.messages.last_error.as_deref(),
                Some("MySQL connection field `database` is required")
            );
        }

        #[test]
        fn empty_connections_returns_empty_effects() {
            let mut state = AppState::new("test".to_string());

            let effects = route(
                &mut state,
                Action::ConfirmConnectionSelection,
                Instant::now(),
            );

            assert!(effects.is_empty());
        }

        #[test]
        fn from_selector_mode_switches_to_normal() {
            let mut state = AppState::new("test".to_string());
            let active_id = ConnectionId::new();
            let other_id = ConnectionId::new();

            state.set_connections(vec![
                create_test_profile_with_id("active", active_id.clone()),
                create_test_profile_with_id("other", other_id),
            ]);
            state.session.activate_connection(
                &active_id,
                "active",
                &endpoint::postgres("postgres://localhost/test"),
            );
            state.modal.set_mode(InputMode::ConnectionSelector);
            state.ui.set_connection_list_selection(Some(1));

            let effects = route(
                &mut state,
                Action::ConfirmConnectionSelection,
                Instant::now(),
            );

            assert_eq!(state.input_mode(), InputMode::ConnectionSelector);
            let effects = finish_selected_lookup(&mut state, &effects);
            assert_eq!(state.input_mode(), InputMode::Normal);
            assert!(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::FetchMetadata { .. }))
            );
        }

        #[rstest::rstest]
        #[case(
            ProfileLoadPurpose::Edit,
            ProfileLoadPurpose::Connect,
            InputMode::Normal
        )]
        #[case(
            ProfileLoadPurpose::Connect,
            ProfileLoadPurpose::Edit,
            InputMode::ConnectionSetup
        )]
        fn repeated_selection_uses_one_lookup_and_applies_the_latest_intent(
            #[case] first: ProfileLoadPurpose,
            #[case] latest: ProfileLoadPurpose,
            #[case] expected_mode: InputMode,
        ) {
            let mut state = AppState::new("test".into());
            state.set_connections(vec![create_test_profile("saved")]);
            state.modal.set_mode(InputMode::ConnectionSelector);
            let effects = load_selected_profile(&mut state, first);

            assert!(load_selected_profile(&mut state, first).is_empty());
            assert!(load_selected_profile(&mut state, latest).is_empty());
            finish_selected_lookup(&mut state, &effects);

            assert_eq!(state.input_mode(), expected_mode);
        }

        #[test]
        fn unreadable_password_opens_for_edit_and_backspace_unlinks_the_blank_field() {
            use crate::model::connection::setup::ConnectionField;
            use crate::ports::outbound::connection_store::{PasswordUpdate, SecretStoreFailure};
            use crate::update::action::InputTarget;

            let mut state = AppState::new("test".into());
            let mut profile = create_test_profile("saved");
            profile.config.password_mut().unwrap().clear();
            state.set_connections(vec![profile.clone()]);
            state.modal.set_mode(InputMode::ConnectionSelector);
            let effects = load_selected_profile(&mut state, ProfileLoadPurpose::Edit);
            let [Effect::LoadConnectionProfile { run_id, .. }] = effects.as_slice() else {
                panic!("expected a saved connection lookup");
            };
            let now = Instant::now();
            route(
                &mut state,
                Action::ConnectionProfileLoaded {
                    run_id: *run_id,
                    outcome: Ok(Box::new(StoredProfile {
                        profile,
                        credential_revision: Some("saved".into()),
                        password_read_failure: Some(SecretStoreFailure::AccessDenied),
                    })),
                },
                now,
            );

            assert_eq!(state.input_mode(), InputMode::ConnectionSetup);
            assert!(state.messages.last_error().unwrap().contains("locked"));
            assert!(matches!(
                state.connection_setup.password_update,
                PasswordUpdate::Unreadable { edited: false, .. }
            ));
            state.connection_setup.focused_field = ConnectionField::Password;
            route(
                &mut state,
                Action::TextBackspace {
                    target: InputTarget::ConnectionSetup,
                },
                now,
            );
            let effects = route(&mut state, Action::ConnectionSetupSave, now);
            assert!(effects.iter().any(|effect| matches!(
                effect,
                Effect::SaveAndConnect {
                    password_update: PasswordUpdate::Unreadable { edited: true, .. },
                    ..
                }
            )));
        }

        #[test]
        fn selecting_another_profile_discards_the_previous_lookup() {
            let mut state = AppState::new("test".into());
            state.set_connections(vec![
                create_test_profile("first"),
                create_test_profile("second"),
            ]);
            state.modal.set_mode(InputMode::ConnectionSelector);
            let first = confirm_connection_selection(&mut state);

            state.ui.set_connection_list_selection(Some(1));
            let second = confirm_connection_selection(&mut state);
            assert!(finish_selected_lookup(&mut state, &first).is_empty());
            assert_eq!(state.input_mode(), InputMode::ConnectionSelector);
            assert!(!finish_selected_lookup(&mut state, &second).is_empty());
            assert_eq!(state.session.active_connection_name(), Some("second"));
        }

        #[test]
        fn from_selector_same_connection_returns_to_normal() {
            let mut state = AppState::new("test".to_string());
            let active_id = ConnectionId::new();

            state.set_connections(vec![create_test_profile_with_id(
                "active",
                active_id.clone(),
            )]);
            state.session.activate_connection(
                &active_id,
                "active",
                &endpoint::postgres("postgres://localhost/test"),
            );
            state.modal.set_mode(InputMode::ConnectionSelector);
            state.ui.set_connection_list_selection(Some(0));

            let effects = route(
                &mut state,
                Action::ConfirmConnectionSelection,
                Instant::now(),
            );

            assert_eq!(state.input_mode(), InputMode::Normal);
            assert!(effects.is_empty());
        }
    }
}
