use {
    crate::locking::UnpoisonedRwLock,
    gtk4::{
        gio::{Settings, SettingsSchemaSource, prelude::SettingsExt},
        glib::{self, KeyFile, KeyFileFlags},
    },
    std::{
        collections::HashMap,
        sync::{Arc, RwLock},
    },
    zbus::{OwnedVariant, Variant},
};

use crate::portals::settings::dbus::map_color_scheme;

pub const NS_FREEDESKTOP_APPEARANCE: &str = "org.freedesktop.appearance";
pub const NS_GNOME_DESKTOP_INTERFACE: &str = "org.gnome.desktop.interface";
pub const NS_GNOME_WM_PREFERENCES: &str = "org.gnome.desktop.wm.preferences";
pub const NS_KDE_KDEGLOBALS: &str = "org.kde.kdeglobals";
pub const KEY_COLOR_SCHEME: &str = "color-scheme";

/// `GSettings` schemas published under their own name.
///
/// This is the list `xdg-desktop-portal-gtk` publishes. GTK reads these
/// namespaces through the portal in a sandbox, for example `button-layout` from
/// `org.gnome.desktop.wm.preferences`, and falls back to built-in defaults when
/// they are missing.
const GSETTINGS_SCHEMAS: [&str; 10] = [
    "org.gnome.desktop.a11y",
    "org.gnome.desktop.a11y.interface",
    "org.gnome.desktop.calendar",
    "org.gnome.desktop.input-sources",
    NS_GNOME_DESKTOP_INTERFACE,
    "org.gnome.desktop.peripherals.mouse",
    "org.gnome.desktop.privacy",
    "org.gnome.desktop.sound",
    NS_GNOME_WM_PREFERENCES,
    "org.gnome.settings-daemon.plugins.xsettings",
];

/// Opens every schema in [`GSETTINGS_SCHEMAS`] that is installed.
///
/// `Settings::new` aborts the process for a missing schema, so each one is looked
/// up first.
pub(crate) fn installed_gsettings() -> Vec<(&'static str, Settings)> {
    let Some(source) = SettingsSchemaSource::default() else {
        tracing::debug!("Settings: no default GSettings schema source");
        return Vec::new();
    };
    GSETTINGS_SCHEMAS
        .into_iter()
        .filter(|schema| {
            let installed = source.lookup(schema, true).is_some();
            if !installed {
                tracing::debug!(schema, "Settings: schema not installed");
            }
            installed
        })
        .map(|schema| (schema, Settings::new(schema)))
        .collect()
}

#[derive(Default, Debug)]
pub struct SettingsState {
    pub namespaces: HashMap<String, HashMap<String, OwnedVariant>>,
}

impl SettingsState {
    pub fn get(&self, ns: &str, key: &str) -> Option<OwnedVariant> {
        self.get_ref(ns, key).cloned()
    }

    /// Borrow a value instead of cloning it.
    ///
    /// Inspection-only callers (diffing a reload, resolving derived appearance
    /// keys) only read the `Variant`, so cloning the whole `OwnedVariant` there
    /// is wasted work. Callers that must retain the value past the borrow --
    /// notably `SettingsPortal::read` -- use [`Self::get`] instead.
    pub fn get_ref(&self, ns: &str, key: &str) -> Option<&OwnedVariant> {
        self.namespaces.get(ns).and_then(|m| m.get(key))
    }

    /// Inserts `val` under `namespaces[ns][key]`.
    ///
    /// The namespace key is materialised only when the namespace is new. A plain
    /// `self.namespaces.entry(ns.to_owned())` allocates a fresh `String` for
    /// *every* call, hashes it, and then throws it away whenever the namespace
    /// already exists. `read_gsettings` inserts one key at a time into the same
    /// `org.gnome.desktop.interface` namespace, so that wasted allocation was
    /// paid once per key on every reload.
    ///
    /// The miss path costs a second hash lookup (`get_mut`, then `insert`).
    /// That happens once per namespace per reload, so trading it for not
    /// allocating on every key is the right way round.
    pub fn insert(&mut self, ns: &str, key: &str, val: OwnedVariant) {
        if let Some(inner) = self.namespaces.get_mut(ns) {
            inner.insert(key.to_owned(), val);
            return;
        }
        let mut inner = HashMap::new();
        inner.insert(key.to_owned(), val);
        self.namespaces.insert(ns.to_owned(), inner);
    }
}

pub struct SettingsAggregator {
    pub state: Arc<RwLock<SettingsState>>,
}

impl Default for SettingsAggregator {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsAggregator {
    pub fn new() -> Self {
        Self {
            state: Arc::new(RwLock::new(SettingsState::default())),
        }
    }

    pub fn reload_all(&mut self) -> Vec<(String, String, OwnedVariant)> {
        let mut new_state = SettingsState::default();

        Self::read_gsettings(&mut new_state);
        Self::read_gtk_settings_ini(&mut new_state, "gtk-3.0");
        Self::read_gtk_settings_ini(&mut new_state, "gtk-4.0");
        Self::read_kdeglobals(&mut new_state);
        Self::resolve_appearance(&mut new_state);

        let mut changes = Vec::new();
        {
            let old_state = self.state.unpoisoned_read();
            for (ns, keys) in &new_state.namespaces {
                for (key, new_val) in keys {
                    if let Some(old_val) = old_state.get_ref(ns, key) {
                        if *old_val != *new_val {
                            changes.push((ns.clone(), key.clone(), new_val.clone()));
                        }
                    } else {
                        changes.push((ns.clone(), key.clone(), new_val.clone()));
                    }
                }
            }
        }

        *self.state.unpoisoned_write() = new_state;

        changes
    }

    fn read_gsettings(state: &mut SettingsState) {
        for (namespace, settings) in installed_gsettings() {
            Self::read_gsettings_schema(state, namespace, &settings);
        }
    }

    fn read_gsettings_schema(state: &mut SettingsState, namespace: &str, settings: &Settings) {
        let Some(schema) = settings.settings_schema() else {
            tracing::debug!(
                schema = namespace,
                "Settings: schema has no settings object"
            );
            return;
        };

        for key in schema.list_keys() {
            let key_str = key.as_str();
            let val = settings.value(key_str);
            let type_string = val.type_().as_str();
            let owned_val = match type_string {
                "s" => val
                    .get::<String>()
                    .and_then(|s| OwnedVariant::try_from(Variant::Str(s.into())).ok()),
                "b" => val
                    .get::<bool>()
                    .and_then(|b| OwnedVariant::try_from(Variant::Bool(b)).ok()),
                "u" => val
                    .get::<u32>()
                    .and_then(|u| OwnedVariant::try_from(Variant::U32(u)).ok()),
                "i" => val
                    .get::<i32>()
                    .and_then(|i| OwnedVariant::try_from(Variant::I32(i)).ok()),
                "d" => val
                    .get::<f64>()
                    .and_then(|d| OwnedVariant::try_from(Variant::F64(d)).ok()),
                _ => None,
            };
            let Some(v) = owned_val else {
                continue;
            };
            state.insert(namespace, key_str, v);
        }
    }

    fn read_gtk_settings_ini(state: &mut SettingsState, version: &str) {
        let mut config_path = glib::user_config_dir();
        config_path.push(version);
        config_path.push("settings.ini");

        let key_file = KeyFile::new();
        if key_file
            .load_from_file(&config_path, KeyFileFlags::NONE)
            .is_err()
        {
            tracing::debug!(path = %config_path.display(), "Settings: could not read GTK settings.ini");
            return;
        }

        let Ok(keys) = key_file.keys("Settings") else {
            tracing::debug!(path = %config_path.display(), "Settings: settings.ini has no [Settings] group");
            return;
        };

        for key in keys {
            let key_str = key.as_str();
            let Ok(val) = key_file.value("Settings", key_str) else {
                continue;
            };

            let variant = match val.as_str() {
                "true" => Variant::Bool(true),
                "false" => Variant::Bool(false),
                other => match other.parse::<i32>() {
                    Ok(num) => Variant::I32(num),
                    Err(_) => Variant::Str(other.into()),
                },
            };
            let owned = OwnedVariant::try_from(variant)
                .expect("Converting primitive Variant to OwnedVariant is infallible");
            state.insert(NS_GNOME_DESKTOP_INTERFACE, key_str, owned);
        }
    }

    fn read_kdeglobals(state: &mut SettingsState) {
        let mut config_path = glib::user_config_dir();
        config_path.push("kdeglobals");

        let key_file = KeyFile::new();
        if key_file
            .load_from_file(&config_path, KeyFileFlags::NONE)
            .is_err()
        {
            tracing::debug!(path = %config_path.display(), "Settings: could not read kdeglobals");
            return;
        }

        let groups = key_file.groups();
        for group in groups {
            let group_str = group.as_str();
            let ns = format!("{NS_KDE_KDEGLOBALS}.{group_str}");
            let Ok(keys) = key_file.keys(group_str) else {
                continue;
            };

            for key in keys {
                let key_str = key.as_str();
                let Ok(val) = key_file.value(group_str, key_str) else {
                    continue;
                };

                // Unlike settings.ini, kdeglobals keeps everything except the
                // two boolean literals as a string, including numeric-looking
                // values. Do not add the i32 parsing used above.
                let variant = match val.as_str() {
                    "true" => Variant::Bool(true),
                    "false" => Variant::Bool(false),
                    other => Variant::Str(other.into()),
                };
                let owned = OwnedVariant::try_from(variant)
                    .expect("Converting primitive Variant to OwnedVariant is infallible");
                state.insert(&ns, key_str, owned);
            }
        }
    }

    fn resolve_appearance(state: &mut SettingsState) {
        let mut color_scheme_val = 0u32;
        if let Some(cs) = state.get_ref(NS_GNOME_DESKTOP_INTERFACE, KEY_COLOR_SCHEME) {
            if let Variant::Str(s) = &**cs {
                color_scheme_val = map_color_scheme(s.as_str());
            }
        } else if let Some(pref_dark) = state.get_ref(
            NS_GNOME_DESKTOP_INTERFACE,
            "gtk-application-prefer-dark-theme",
        ) && let Variant::Bool(b) = &**pref_dark
        {
            color_scheme_val = if *b { 1 } else { 2 };
        }
        state.insert(
            NS_FREEDESKTOP_APPEARANCE,
            KEY_COLOR_SCHEME,
            OwnedVariant::try_from(Variant::U32(color_scheme_val))
                .expect("Converting primitive Variant to OwnedVariant is infallible"),
        );

        let mut contrast_val = 0u32;
        if let Some(hc) = state.get_ref(NS_GNOME_DESKTOP_INTERFACE, "gtk-theme-name")
            && let Variant::Str(s) = &**hc
            && s.as_str().contains("HighContrast")
        {
            contrast_val = 1;
        }
        state.insert(
            NS_FREEDESKTOP_APPEARANCE,
            "contrast",
            OwnedVariant::try_from(Variant::U32(contrast_val))
                .expect("Converting primitive Variant to OwnedVariant is infallible"),
        );

        let mut reduced_motion_val = 0u32;
        if let Some(ea) = state.get_ref(NS_GNOME_DESKTOP_INTERFACE, "gtk-enable-animations")
            && let Variant::Bool(b) = &**ea
        {
            reduced_motion_val = if *b { 0 } else { 1 };
        }
        state.insert(
            NS_FREEDESKTOP_APPEARANCE,
            "reduced-motion",
            OwnedVariant::try_from(Variant::U32(reduced_motion_val))
                .expect("Converting primitive Variant to OwnedVariant is infallible"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bool_value(v: bool) -> OwnedVariant {
        OwnedVariant::try_from(Variant::Bool(v))
            .expect("primitive Variant to OwnedVariant is infallible")
    }

    #[test]
    fn insert_populates_the_named_namespace() {
        let mut state = SettingsState::default();
        state.insert(
            NS_GNOME_DESKTOP_INTERFACE,
            "gtk-theme-name",
            bool_value(true),
        );

        assert_eq!(state.namespaces.len(), 1);
        assert!(state.namespaces.contains_key(NS_GNOME_DESKTOP_INTERFACE));
        assert!(
            state
                .namespaces
                .get(NS_GNOME_DESKTOP_INTERFACE)
                .unwrap()
                .contains_key("gtk-theme-name")
        );
        assert_eq!(
            state.get(NS_GNOME_DESKTOP_INTERFACE, "gtk-theme-name"),
            Some(bool_value(true))
        );
    }

    #[test]
    fn insert_replaces_an_existing_key() {
        let mut state = SettingsState::default();
        state.insert(
            NS_GNOME_DESKTOP_INTERFACE,
            "gtk-enable-animations",
            bool_value(true),
        );
        state.insert(
            NS_GNOME_DESKTOP_INTERFACE,
            "gtk-enable-animations",
            bool_value(false),
        );

        assert_eq!(state.namespaces.len(), 1);
        assert_eq!(
            state.get(NS_GNOME_DESKTOP_INTERFACE, "gtk-enable-animations"),
            Some(bool_value(false))
        );
    }

    #[test]
    fn insert_separates_distinct_namespaces() {
        let mut state = SettingsState::default();
        state.insert(NS_GNOME_DESKTOP_INTERFACE, "shared-key", bool_value(true));
        state.insert(NS_FREEDESKTOP_APPEARANCE, "shared-key", bool_value(false));

        assert_eq!(state.namespaces.len(), 2);
        assert_eq!(
            state.get(NS_GNOME_DESKTOP_INTERFACE, "shared-key"),
            Some(bool_value(true))
        );
        assert_eq!(
            state.get(NS_FREEDESKTOP_APPEARANCE, "shared-key"),
            Some(bool_value(false))
        );
    }

    #[test]
    fn get_returns_none_for_unknown_namespace_and_key() {
        let mut state = SettingsState::default();
        state.insert(NS_GNOME_DESKTOP_INTERFACE, "present", bool_value(true));

        assert_eq!(state.get(NS_FREEDESKTOP_APPEARANCE, "present"), None);
        assert_eq!(state.get(NS_GNOME_DESKTOP_INTERFACE, "absent"), None);
    }

    /// A sandboxed GTK app reads the titlebar buttons from this namespace.
    /// Hosts without the schema have nothing to publish.
    #[test]
    fn installed_gsettings_schemas_keep_their_own_namespace() {
        let mut state = SettingsState::default();
        SettingsAggregator::read_gsettings(&mut state);

        let installed = installed_gsettings();
        for (namespace, _) in &installed {
            assert!(
                state.namespaces.contains_key(*namespace),
                "{namespace} is installed but not published"
            );
        }
        assert_eq!(state.namespaces.len(), installed.len());

        if let Some((_, settings)) = installed
            .iter()
            .find(|(namespace, _)| *namespace == NS_GNOME_WM_PREFERENCES)
        {
            let expected = settings.string("button-layout");
            assert_eq!(
                state.get(NS_GNOME_WM_PREFERENCES, "button-layout"),
                OwnedVariant::try_from(Variant::Str(expected.as_str().into())).ok()
            );
        }
    }

    /// Loading N keys into one namespace must cost one allocation per key, not
    /// a throwaway namespace `String` each time. `read_gsettings` does exactly
    /// that, once per key, on every reload.
    #[test]
    fn insert_into_one_namespace_allocates_one_key_string_per_key() {
        let keys: Vec<String> = (0..64).map(|i| format!("key-{i}")).collect();
        let mut state = SettingsState::default();
        // Warm up, then reserve the final table size, so the only allocations
        // left to observe are the key `String`s themselves. Without this the
        // bound below would depend on hashbrown's growth schedule.
        state.insert(NS_GNOME_DESKTOP_INTERFACE, "warmup", bool_value(true));
        state
            .namespaces
            .get_mut(NS_GNOME_DESKTOP_INTERFACE)
            .expect("namespace just inserted")
            .reserve(keys.len());

        let scope = crate::alloc_probe::AllocScope::start();
        for key in &keys {
            state.insert(NS_GNOME_DESKTOP_INTERFACE, key, bool_value(true));
        }
        let snap = scope.finish();

        assert_eq!(
            state.namespaces.len(),
            1,
            "all keys belong to a single namespace",
        );
        assert_eq!(
            snap.count as usize,
            keys.len(),
            "exactly one owned key per insert, and no per-call namespace String",
        );
    }
}
