use super::*;
use hmesh_core::test_recipe::{RecipeRef, TestRecipe};

pub(super) fn approve_in(tx: &Transaction, task: &TaskRecord, digest: Option<&str>) -> Result<()> {
    if task.request.test_recipe.is_none() {
        return Ok(());
    }
    let digest = digest.ok_or_else(|| {
        MeshError::input("test recipe approval requires an execution configuration digest")
    })?;
    tx.execute(
        "INSERT INTO test_recipe_approvals VALUES (?1,?2)",
        params![task.task_id.to_string(), digest],
    )
    .map_err(internal)?;
    Ok(())
}

impl Store {
    pub fn register_test_recipe(&self, recipe: &TestRecipe) -> Result<()> {
        recipe.validate()?;
        let reference = &recipe.card.reference;
        self.transaction(|tx| {
            let latest: Option<String> = tx.query_row(
                "SELECT record_json FROM test_recipes WHERE recipe_id=?1 ORDER BY revision DESC LIMIT 1",
                [&reference.recipe_id], |r| r.get(0),
            ).optional().map_err(internal)?;
            let body = encode(recipe)?;
            let mut revision = 1;
            if let Some(latest) = latest {
                let prior: TestRecipe = decode(&latest)?;
                if latest == body {
                    return Ok(());
                }
                if prior.card.agent_id != recipe.card.agent_id || prior.card.project_id != recipe.card.project_id {
                    return Err(MeshError::input("recipe revisions must keep their original Agent and project"));
                }
                revision = prior.card.reference.revision + 1;
            }
            if reference.revision != revision {
                return Err(MeshError::new(ErrorCode::TaskConflict, "test recipe revisions are immutable and must advance one at a time"));
            }
            let total: usize = tx.query_row("SELECT count(*) FROM test_recipes", [], |r| r.get(0)).map_err(internal)?;
            if total >= 1024 {
                return Err(MeshError::new(ErrorCode::RateLimited, "node test recipe revision capacity reached"));
            }
            tx.execute("INSERT INTO test_recipes VALUES(?1,?2,?3)", params![reference.recipe_id,reference.revision,body]).map_err(internal)?;
            Ok(())
        })
    }

    pub fn active_test_recipes(&self) -> Result<Vec<TestRecipe>> {
        self.read(|c| {
            let mut q = c.prepare("SELECT record_json FROM test_recipes r WHERE revision=(SELECT max(revision) FROM test_recipes WHERE recipe_id=r.recipe_id) ORDER BY recipe_id").map_err(internal)?;
            q.query_map([], |r| r.get::<_,String>(0)).map_err(internal)?
                .map(|row| decode(&row.map_err(internal)?)).collect()
        })
    }

    pub fn active_test_recipe(&self, wanted: &RecipeRef) -> Result<TestRecipe> {
        self.read(|c| {
            let text: Option<String> = c.query_row(
                "SELECT record_json FROM test_recipes WHERE recipe_id=?1 ORDER BY revision DESC LIMIT 1",
                [&wanted.recipe_id], |r| r.get(0),
            ).optional().map_err(internal)?;
            let recipe: TestRecipe = decode(&text.ok_or_else(|| MeshError::input("test recipe is not registered"))?)?;
            if &recipe.card.reference != wanted {
                return Err(MeshError::new(ErrorCode::TaskConflict, "test recipe revision is no longer active"));
            }
            Ok(recipe)
        })
    }

    pub fn approved_test_configuration(&self, id: Uuid) -> Result<String> {
        self.read(|c| {
            c.query_row(
                "SELECT config_digest FROM test_recipe_approvals WHERE task_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?
            .ok_or_else(|| {
                MeshError::new(
                    ErrorCode::PermissionDenied,
                    "test recipe has no bound local approval",
                )
            })
        })
    }
}
