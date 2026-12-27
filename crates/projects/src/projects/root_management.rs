//! Изменение привязок сборок. Каталог и журнал черновиков доступны
//! только через их репозитории; порядок блокировок: каталог → черновики.
use std::path::Path;

use super::{Project, ProjectError, ProjectRepository, RecoveryRepository, ServerRootId};

pub struct RootMaintenance<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
}

impl<'a> RootMaintenance<'a> {
    pub fn new(projects: &'a ProjectRepository, recovery: &'a RecoveryRepository) -> Self {
        Self { projects, recovery }
    }

    pub fn relink(
        &self,
        expected: &Project,
        id: ServerRootId,
        path: &Path,
    ) -> Result<Project, ProjectError> {
        self.projects.update_project(expected, |project| {
            let path = self.projects.resolve_root_path(path)?;
            let recovery = super::repository::resolve_storage_path(self.recovery.storage_path())?;
            if path.starts_with(&recovery) || recovery.starts_with(&path) {
                return Err(ProjectError::RootOverlapsStorage);
            }
            let root = project.root(&id)?;
            if root.path == path {
                return Ok(());
            }
            if project.roots.iter().any(|r| r.id != id && r.path == path) {
                return Err(ProjectError::DuplicateRootPath);
            }
            self.ensure_no_drafts(project, id)?;
            let root = project
                .roots
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or(ProjectError::RootNotFound)?;
            root.revision = root
                .revision
                .checked_add(1)
                .ok_or(ProjectError::IdExhausted)?;
            root.path = path;
            root.legacy_core = None;
            root.artifacts = None;
            root.artifacts_stale = false;
            Ok(())
        })
    }

    pub fn remove(&self, expected: &Project, id: ServerRootId) -> Result<Project, ProjectError> {
        self.projects.update_project(expected, |project| {
            project.root(&id)?;
            self.ensure_no_drafts(project, id)?;
            // Удаляем исключительно запись каталога, не дерево на диске.
            project.roots.retain(|root| root.id != id);
            Ok(())
        })
    }

    fn ensure_no_drafts(&self, project: &Project, id: ServerRootId) -> Result<(), ProjectError> {
        if self
            .recovery
            .list(project)?
            .iter()
            .any(|file| file.root_id() == id)
        {
            return Err(ProjectError::RootHasDrafts);
        }
        Ok(())
    }
}
