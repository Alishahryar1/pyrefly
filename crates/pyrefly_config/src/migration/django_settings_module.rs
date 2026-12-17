/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use configparser::ini::Ini;
use pyrefly_python::module_name::ModuleName;

use crate::config::ConfigFile;
use crate::migration::config_option_migrater::ConfigOptionMigrater;
use crate::migration::pyright::PyrightConfig;

/// Configuration option for Django settings module (`[mypy.plugins.django-stubs]` / `[tool.django-stubs]`).
pub(crate) struct DjangoSettingsModuleConfig;

impl ConfigOptionMigrater for DjangoSettingsModuleConfig {
    fn migrate_from_mypy(
        &self,
        mypy_cfg: &Ini,
        pyrefly_cfg: &mut ConfigFile,
    ) -> anyhow::Result<()> {
        let raw = mypy_cfg
            .get("mypy.plugins.django-stubs", "django_settings_module")
            .ok_or_else(|| anyhow::anyhow!("No django_settings_module found in mypy config"))?;

        let trimmed = raw.trim();
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();

        let module = ModuleName::from_str(unquoted);
        if !module.is_importable() {
            return Err(anyhow::anyhow!(
                "Invalid django_settings_module `{unquoted}` in mypy config"
            ));
        }

        pyrefly_cfg.django_settings_module = Some(module);
        Ok(())
    }

    fn migrate_from_pyright(
        &self,
        _pyright_cfg: &PyrightConfig,
        _pyrefly_cfg: &mut ConfigFile,
    ) -> anyhow::Result<()> {
        Err(anyhow::anyhow!(
            "Pyright does not have a django_settings_module option"
        ))
    }
}

#[cfg(test)]
mod tests {
    use configparser::ini::Ini;

    use super::*;
    use crate::migration::test_util::default_pyright_config;

    #[test]
    fn test_migrate_from_mypy_unquoted() {
        let mut mypy_cfg = Ini::new();
        mypy_cfg.set(
            "mypy.plugins.django-stubs",
            "django_settings_module",
            Some("myproject.settings".to_owned()),
        );

        let mut pyrefly_cfg = ConfigFile::default();
        DjangoSettingsModuleConfig
            .migrate_from_mypy(&mypy_cfg, &mut pyrefly_cfg)
            .expect("django_settings_module should migrate");

        assert_eq!(
            pyrefly_cfg.django_settings_module,
            Some(ModuleName::from_str("myproject.settings"))
        );
    }

    #[test]
    fn test_migrate_from_mypy_quoted() {
        for raw in ["\"myproject.settings\"", "'myproject.settings'"] {
            let mut mypy_cfg = Ini::new();
            mypy_cfg.set(
                "mypy.plugins.django-stubs",
                "django_settings_module",
                Some(raw.to_owned()),
            );

            let mut pyrefly_cfg = ConfigFile::default();
            DjangoSettingsModuleConfig
                .migrate_from_mypy(&mypy_cfg, &mut pyrefly_cfg)
                .expect("quoted django_settings_module should migrate");

            assert_eq!(
                pyrefly_cfg.django_settings_module,
                Some(ModuleName::from_str("myproject.settings"))
            );
        }
    }

    #[test]
    fn test_migrate_from_mypy_missing_or_invalid() {
        let mypy_cfg = Ini::new();
        let mut pyrefly_cfg = ConfigFile::default();
        assert!(
            DjangoSettingsModuleConfig
                .migrate_from_mypy(&mypy_cfg, &mut pyrefly_cfg)
                .is_err()
        );
        assert_eq!(pyrefly_cfg.django_settings_module, None);

        let mut invalid_cfg = Ini::new();
        invalid_cfg.set(
            "mypy.plugins.django-stubs",
            "django_settings_module",
            Some("not a valid module".to_owned()),
        );
        assert!(
            DjangoSettingsModuleConfig
                .migrate_from_mypy(&invalid_cfg, &mut pyrefly_cfg)
                .is_err()
        );
        assert_eq!(pyrefly_cfg.django_settings_module, None);
    }

    #[test]
    fn test_migrate_from_pyright_errors() {
        let mut pyrefly_cfg = ConfigFile::default();
        assert!(
            DjangoSettingsModuleConfig
                .migrate_from_pyright(&default_pyright_config(), &mut pyrefly_cfg)
                .is_err()
        );
        assert_eq!(pyrefly_cfg.django_settings_module, None);
    }
}
