//! Inventory evidence is local. Profile bindings preserve an Agent's owner settings and lifecycle.
use super::*;
use hmesh_core::agent_inventory::AgentInventory;
use std::path::PathBuf;

pub struct InventoryBinding {
    pub card: AgentCard,
    pub config: AgentConfig,
}

pub enum InventoryRegistration {
    Bound(Box<InventoryBinding>),
    NeedsBinding,
    Available,
}

impl Store {
    pub fn agent_inventory(&self) -> Result<AgentInventory> {
        self.read(|conn| {
            let saved: Option<Option<String>> = conn
                .query_row(
                    "SELECT report_json FROM agent_inventory_settings WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            saved
                .flatten()
                .as_deref()
                .map(decode)
                .transpose()
                .map(Option::unwrap_or_default)
        })
    }

    pub fn save_agent_inventory(&self, report: &AgentInventory) -> Result<()> {
        self.read(|conn| {
            conn.execute(
                "INSERT INTO agent_inventory_settings(singleton,report_json) VALUES(1,?1)
                ON CONFLICT(singleton) DO UPDATE SET report_json=excluded.report_json",
                [encode(report)?],
            )
            .map_err(internal)?;
            Ok(())
        })
    }

    pub fn inventory_project(&self) -> Result<Option<PathBuf>> {
        self.read(|conn| {
            let root: Option<Option<String>> = conn
                .query_row(
                    "SELECT project_root FROM agent_inventory_settings WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            Ok(root.flatten().map(PathBuf::from))
        })
    }

    pub fn set_inventory_project(&self, root: &Path) -> Result<()> {
        let root = root
            .to_str()
            .ok_or_else(|| MeshError::input("inventory project path must be UTF-8"))?;
        self.read(|conn| {
            conn.execute(
                "INSERT INTO agent_inventory_settings(singleton,project_root) VALUES(1,?1)
                ON CONFLICT(singleton) DO UPDATE SET project_root=excluded.project_root",
                [root],
            )
            .map_err(internal)?;
            Ok(())
        })
    }

    pub fn inventory_registration(
        &self,
        profile: &str,
        kind: HarnessKind,
        executable: Option<&Path>,
    ) -> Result<InventoryRegistration> {
        self.read(|conn| registration(conn, profile, kind, executable, None))
    }

    pub fn scoped_inventory_registration(
        &self,
        profile: &str,
        kind: HarnessKind,
        agent: Uuid,
    ) -> Result<InventoryRegistration> {
        self.read(|conn| registration(conn, profile, kind, None, Some(agent)))
    }

    pub fn register_inventory_agent(
        &self,
        profile: &str,
        card: &AgentCard,
        config: &AgentConfig,
        scoped: bool,
    ) -> Result<InventoryRegistration> {
        config.validate()?;
        self.transaction(|tx| {
            match registration(
                tx,
                profile,
                config.agent.harness,
                Some(&config.adapter.executable),
                scoped.then_some(card.agent_id),
            )? {
                InventoryRegistration::Available => {
                    register_agent_in(tx, card, config)?;
                    bind_in(tx, profile, card.agent_id)?;
                    Ok(InventoryRegistration::Bound(Box::new(InventoryBinding {
                        card: card.clone(),
                        config: config.clone(),
                    })))
                }
                existing => Ok(existing),
            }
        })
    }

    pub fn bind_inventory_agent(
        &self,
        profile: &str,
        kind: HarnessKind,
        agent: Uuid,
    ) -> Result<()> {
        self.transaction(|tx| {
            let (_, config) = tx
                .query_row(
                    "SELECT card_json,config_json FROM agents WHERE agent_id=?1",
                    [agent.to_string()],
                    agent_row,
                )
                .optional()
                .map_err(internal)?
                .ok_or_else(|| MeshError::input("selected Agent does not exist"))
                .and_then(decode_agent)?;
            if config.agent.harness != kind || config.is_legacy_dsh() {
                return Err(MeshError::input(
                    "selected Agent does not use this product's current ACP registration",
                ));
            }
            bind_in(tx, profile, agent)
        })
    }
}

fn registration(
    conn: &Connection,
    profile: &str,
    kind: HarnessKind,
    executable: Option<&Path>,
    scoped: Option<Uuid>,
) -> Result<InventoryRegistration> {
    if let Some(row) = conn.query_row(
        "SELECT a.card_json,a.config_json FROM agent_inventory_profiles p JOIN agents a USING(agent_id) WHERE p.profile_id=?1",
        [profile],agent_row,
    ).optional().map_err(internal)? {
        let (card,config) = decode_agent(row)?;
        return Ok(InventoryRegistration::Bound(Box::new(InventoryBinding { card,config })));
    }
    if let Some(id) = scoped {
        let row = conn
            .query_row(
                "SELECT card_json,config_json FROM agents WHERE agent_id=?1",
                [id.to_string()],
                agent_row,
            )
            .optional()
            .map_err(internal)?;
        return match row.map(decode_agent).transpose()? {
            Some((card, config)) if config.agent.harness == kind && !config.is_legacy_dsh() => {
                Ok(InventoryRegistration::Bound(Box::new(InventoryBinding {
                    card,
                    config,
                })))
            }
            Some(_) => Ok(InventoryRegistration::NeedsBinding),
            None => Ok(InventoryRegistration::Available),
        };
    }
    let mut query = conn.prepare("SELECT a.card_json,a.config_json,p.profile_id FROM agents a LEFT JOIN agent_inventory_profiles p USING(agent_id)
        WHERE json_extract(a.config_json,'$.agent.harness')=?1").map_err(internal)?;
    let candidates = query
        .query_map([kind.as_str()], |row| {
            Ok((agent_row(row)?, row.get::<_, Option<String>>(2)?))
        })
        .map_err(internal)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(internal)?;
    match candidates.as_slice() {
        [] => Ok(InventoryRegistration::Available),
        [(row, None)] => {
            let (card, config) = decode_agent(row.clone())?;
            if !config.is_legacy_dsh()
                && executable.is_some_and(|path| path == config.adapter.executable)
            {
                Ok(InventoryRegistration::Bound(Box::new(InventoryBinding {
                    card,
                    config,
                })))
            } else {
                Ok(InventoryRegistration::NeedsBinding)
            }
        }
        _ => Ok(InventoryRegistration::NeedsBinding),
    }
}

fn bind_in(conn: &Connection, profile: &str, agent: Uuid) -> Result<()> {
    let conflict: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_inventory_profiles
        WHERE (profile_id=?1 AND agent_id<>?2) OR (agent_id=?2 AND profile_id<>?1))",
            params![profile, agent.to_string()],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if conflict {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "profile or Agent is already bound",
        ));
    }
    conn.execute(
        "INSERT OR IGNORE INTO agent_inventory_profiles VALUES(?1,?2)",
        params![profile, agent.to_string()],
    )
    .map_err(internal)?;
    Ok(())
}
