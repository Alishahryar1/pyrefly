/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::cmp::Ordering;
use std::fmt;
use std::fmt::Debug;
use std::hash::Hash;
use std::hash::Hasher;
use std::path::PathBuf;

use dupe::Dupe;
use pyrefly_python::module_key::ExactModuleKey;
use pyrefly_python::module_key::ModuleKey;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::module_name::ModuleNameWithKind;
use pyrefly_python::module_path::ModulePath;
use pyrefly_python::sys_info::SysInfo;
use starlark_map::StarlarkHasher;
use static_interner::Intern;
use static_interner::Interner;

static SITE_PACKAGE_PATH_INTERNER: Interner<Vec<PathBuf>> = Interner::new();

/// The site-package path of a Python environment. Interned so that copying, comparing and
/// hashing it is cheap. There is about one value per Python environment, so the memory that
/// interning never frees is negligible.
#[derive(Clone, Dupe, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SitePackagePath(Intern<Vec<PathBuf>>);

impl SitePackagePath {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self(SITE_PACKAGE_PATH_INTERNER.intern(paths))
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }
}

/// The identity's fields are already interned and carry good hashes, so a fast hasher suffices.
static HANDLE_IDENTITY_INTERNER: Interner<HandleIdentity, StarlarkHasher> = Interner::new();

/// The fields of a handle that equality, hashing and ordering compare. There is one entry per
/// module and Python environment that a handle was created for, and entries are never freed.
#[derive(Debug)]
struct HandleIdentity {
    /// The module's name and the path it was loaded from. A handle identifies its module by the
    /// exact key, so the in-memory and on-disk versions of a file have different handles.
    key: ModuleKey,
    sys_info: SysInfo,
    /// The site-package path of the Python environment this module is checked in, when that is an
    /// importer's environment rather than its own config's. One file can therefore have several
    /// handles.
    importer_site_package_path: Option<SitePackagePath>,
    /// Whether import resolution for this handle and its transitive imports ignores
    /// `replace-imports-with-any` and `replace-untyped-imports-with-any`. Used on demand by IDE
    /// queries while keeping the type-checking view untouched.
    ignore_import_replacements: bool,
}

impl HandleIdentity {
    fn fields(&self) -> (ExactModuleKey, SysInfo, Option<SitePackagePath>, bool) {
        (
            self.key.exact(),
            self.sys_info,
            self.importer_site_package_path,
            self.ignore_import_replacements,
        )
    }

    fn intern(self) -> Intern<Self> {
        HANDLE_IDENTITY_INTERNER.intern(self)
    }
}

impl PartialEq for HandleIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.fields() == other.fields()
    }
}

impl Eq for HandleIdentity {}

impl Hash for HandleIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.fields().hash(state);
    }
}

/// A handle to a Python module, containing its key, system information and the Python environment
/// it is checked in. The fields that identify it are interned, so a handle is two words, and
/// comparing and hashing it costs about as much as for a pointer.
#[derive(Clone, Dupe)]
pub struct Handle {
    identity: Intern<HandleIdentity>,
    /// Whether the module name was inferred by fallback search path heuristics. This is not part of
    /// the handle's identity: equality, hashing and ordering ignore it.
    is_fallback: bool,
}

impl PartialEq for Handle {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl Eq for Handle {}

/// The hash stored with the interned identity.
impl Hash for Handle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity.hash(state);
    }
}

impl PartialOrd for Handle {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Orders by exact module key, `SysInfo`, importer site-package path and import-replacement
/// bypassing, which is the same in every run.
impl Ord for Handle {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.identity == other.identity {
            return Ordering::Equal;
        }
        self.identity.fields().cmp(&other.identity.fields())
    }
}

impl Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("identity", &*self.identity)
            .field("is_fallback", &self.is_fallback)
            .finish()
    }
}

impl Handle {
    /// Create a new handle with a guaranteed module name.
    pub fn new(module: ModuleName, path: ModulePath, sys_info: SysInfo) -> Self {
        Self::from_key(ModuleKey::new(module, &path), sys_info)
    }

    /// Create a new handle with a guaranteed module name for the module with `key`.
    pub fn from_key(key: ModuleKey, sys_info: SysInfo) -> Self {
        Self {
            identity: HandleIdentity {
                key,
                sys_info,
                importer_site_package_path: None,
                ignore_import_replacements: false,
            }
            .intern(),
            is_fallback: false,
        }
    }

    /// A handle for another module with the same `SysInfo`, checked in the Python environment of
    /// its own config.
    pub fn for_module(&self, module: ModuleName, path: ModulePath) -> Self {
        Self::new(module, path, self.sys_info().dupe())
    }

    /// Create a new handle from a ModuleNameWithKind.
    pub fn from_with_module_name_kind(
        module: ModuleNameWithKind,
        path: ModulePath,
        sys_info: SysInfo,
    ) -> Self {
        Self {
            is_fallback: module.is_fallback(),
            ..Self::new(module.name(), path, sys_info)
        }
    }

    /// This module, checked in the Python environment with site-package path `path`, or in the
    /// Python environment of its own config if `path` is `None`.
    pub fn with_importer_site_package_path(self, path: Option<SitePackagePath>) -> Self {
        Self {
            identity: HandleIdentity {
                importer_site_package_path: path,
                ..*self.identity
            }
            .intern(),
            ..self
        }
    }

    /// This module, with import-replacement bypassing enabled or disabled.
    #[expect(dead_code, reason = "preparatory plumbing for an upcoming commit")]
    pub(crate) fn with_ignore_import_replacements(self, ignore: bool) -> Self {
        Self {
            identity: HandleIdentity {
                ignore_import_replacements: ignore,
                ..*self.identity
            }
            .intern(),
            ..self
        }
    }

    /// Get the underlying module name.
    pub fn module(&self) -> ModuleName {
        self.key().name()
    }

    /// Get the module name kind (guaranteed or fallback).
    pub fn module_kind(&self) -> ModuleNameWithKind {
        if self.is_fallback {
            ModuleNameWithKind::fallback(self.module())
        } else {
            ModuleNameWithKind::guaranteed(self.module())
        }
    }

    pub fn path(&self) -> &ModulePath {
        self.key().path()
    }

    /// The module's name and the path it was loaded from.
    pub fn key(&self) -> ModuleKey {
        self.identity.key
    }

    pub fn sys_info(&self) -> &SysInfo {
        &self.identity.deref_static().sys_info
    }

    pub fn importer_site_package_path(&self) -> Option<SitePackagePath> {
        self.identity.importer_site_package_path
    }

    #[expect(dead_code, reason = "preparatory plumbing for an upcoming commit")]
    pub(crate) fn ignore_import_replacements(&self) -> bool {
        self.identity.ignore_import_replacements
    }

    /// Returns true if this handle's module name was created using fallback heuristics.
    /// When true, the module name is not reliable for determining project structure.
    pub fn is_fallback(&self) -> bool {
        self.is_fallback
    }
}
