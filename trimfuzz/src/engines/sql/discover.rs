//! Looks for migrations and schema files in a project.
use anyhow::Result;
use std::fmt::Write;
use std::path::Path;

/// Where the common tools keep their SQL, and what is special about it.
const PLACES: &[(&str, &str)] = &[
    ("supabase/migrations/*.sql", "platform = \"supabase\""),
    ("prisma/migrations/*/migration.sql", ""),
    ("drizzle/*.sql", ""),
    ("db/migrations/*.sql", ""),
    ("db/migrate/*.sql", ""),
    ("db/schema.sql", ""),
    ("db/structure.sql", ""),
    ("migrations/*.up.sql", ""),
    ("migrations/*/up.sql", ""),
    ("migrations/*.sql", ""),
    ("schema.sql", ""),
];
const SQLITE: &[&str] = &["autoincrement", "pragma ", "without rowid", "strict;", "datetime('now')", "unixepoch()"];
const MYSQL: &[&str] = &["engine=", "auto_increment"];
const POSTGRES: &[&str] = &["timestamptz", "jsonb", "plpgsql", "serial", "uuid", "::", "create extension", "timestamp("];

pub fn discover(root: &Path) -> Result<String> {
    let mut out = String::new();
    for (pattern, more) in PLACES {
        let Ok(files) = super::files(root, &[pattern.to_string()]) else { continue };
        let text: String = files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<Vec<_>>().join("\n").to_lowercase();
        let count = |signs: &[&str]| signs.iter().map(|s| text.matches(s).count()).sum::<usize>();
        let (sqlite, postgres) = (count(SQLITE), count(POSTGRES));
        if count(MYSQL) > 0 && postgres == 0 {
            continue;
        }
        let kind = if sqlite > postgres && more.is_empty() { "sqlite" } else { "postgres" };
        let _ = write!(out, "[[sql]]\nname = \"database\"\nkind = \"{kind}\"\nmigrations = [\"{pattern}\"]\n");
        if !more.is_empty() {
            let _ = writeln!(out, "{more}");
        }
        // The others usually describe the same database again.
        break;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn proposes_a_valid_config_for_migrations() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(discover(dir.path()).unwrap(), "");
        std::fs::create_dir(dir.path().join("migrations")).unwrap();
        std::fs::write(dir.path().join("migrations/1.sql"), "CREATE TABLE a (id INTEGER PRIMARY KEY AUTOINCREMENT);").unwrap();
        let found = discover(dir.path()).unwrap();
        assert!(found.contains("sqlite"), "{found}");
        assert_eq!(Config::parse(&found, dir.path().into()).unwrap().sql.len(), 1);
        std::fs::create_dir_all(dir.path().join("supabase/migrations")).unwrap();
        std::fs::write(dir.path().join("supabase/migrations/1.sql"), "create table a (id uuid);").unwrap();
        let found = discover(dir.path()).unwrap();
        assert!(found.contains("supabase\"") && found.contains("postgres"), "{found}");
        Config::parse(&found, dir.path().into()).unwrap();
    }
}
