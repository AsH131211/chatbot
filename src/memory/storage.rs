use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, time::Duration};

#[derive(Debug, serde::Serialize)]
pub struct Fact {
    pub id: i64,
    pub category: String,
    pub content: String,
}

#[derive(Debug)]
pub struct Hit {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub score: f64,
}

pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_millis(500))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
    Ok(db)
}

pub fn initialise(db: &Connection) -> Result<()> {
    db.execute_batch("
        PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS conversations (id TEXT PRIMARY KEY, created INTEGER NOT NULL DEFAULT (unixepoch()));
        CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK(role IN ('user','assistant','tool')), content TEXT NOT NULL,
            created INTEGER NOT NULL DEFAULT (unixepoch()), metadata TEXT, recall INTEGER NOT NULL DEFAULT 1
        );
        CREATE INDEX IF NOT EXISTS messages_conversation ON messages(conversation,id);
        CREATE VIRTUAL TABLE IF NOT EXISTS message_search USING fts5(content, tokenize='unicode61');
        CREATE TRIGGER IF NOT EXISTS message_insert AFTER INSERT ON messages WHEN new.recall=1 BEGIN
            INSERT INTO message_search(rowid,content) VALUES(new.id,new.content);
        END;
        CREATE TRIGGER IF NOT EXISTS message_delete AFTER DELETE ON messages BEGIN
            DELETE FROM message_search WHERE rowid=old.id;
        END;
        CREATE TRIGGER IF NOT EXISTS message_hide AFTER UPDATE OF recall ON messages WHEN new.recall=0 BEGIN
            DELETE FROM message_search WHERE rowid=new.id;
        END;
        CREATE TABLE IF NOT EXISTS facts (
            id INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            source INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
            category TEXT NOT NULL, slot TEXT NOT NULL, content TEXT NOT NULL,
            updated INTEGER NOT NULL DEFAULT (unixepoch()), UNIQUE(conversation,slot)
        );
        CREATE INDEX IF NOT EXISTS facts_slot_source ON facts(slot, source);
        CREATE VIRTUAL TABLE IF NOT EXISTS fact_search USING fts5(content, tokenize='unicode61');
        CREATE TRIGGER IF NOT EXISTS fact_insert AFTER INSERT ON facts BEGIN
            INSERT INTO fact_search(rowid,content) VALUES(new.id,new.slot||' '||new.content);
        END;
        CREATE TRIGGER IF NOT EXISTS fact_update AFTER UPDATE OF content ON facts BEGIN
            DELETE FROM fact_search WHERE rowid=old.id;
            INSERT INTO fact_search(rowid,content) VALUES(new.id,new.slot||' '||new.content);
        END;
        CREATE TRIGGER IF NOT EXISTS fact_delete AFTER DELETE ON facts BEGIN
            DELETE FROM fact_search WHERE rowid=old.id;
        END;
    ")?;
    Ok(())
}

pub fn save_turn(
    db: &mut Connection,
    conversation: &str,
    user: &str,
    answer: &str,
    metadata: Option<&str>,
    fact: Option<(&str, &str)>,
) -> Result<i64> {
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO conversations(id) VALUES(?)",
        [conversation],
    )?;
    tx.execute(
        "INSERT INTO messages(conversation,role,content,recall) VALUES(?,'user',?,?)",
        params![conversation, user, !super::sensitive(user)],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute("INSERT INTO messages(conversation,role,content,metadata,recall) VALUES(?,'assistant',?,?,?)",
        params![conversation, answer, metadata, !super::sensitive(answer) && !super::sensitive(user)])?;
    if let Some((category, slot)) = fact {
        save_fact(&tx, id, category, slot)?;
    }
    tx.commit()?;
    Ok(id)
}

pub fn save_fact(db: &Connection, source: i64, category: &str, slot: &str) -> Result<()> {
    db.execute("
        UPDATE messages SET recall=0 WHERE (id-CASE role WHEN 'assistant' THEN 1 ELSE 0 END) IN (
            SELECT old.source FROM facts old JOIN messages new ON old.conversation=new.conversation
            WHERE new.id=?1 AND new.role='user' AND new.recall=1 AND old.slot=?3 AND old.source<new.id
                AND old.content<>new.content
        )", params![source, category, slot])?;
    db.execute("
        INSERT INTO facts(conversation,source,category,slot,content)
          SELECT conversation,id,?2,?3,content FROM messages WHERE id=?1 AND role='user' AND recall=1
        ON CONFLICT(conversation,slot) DO UPDATE SET
          content=excluded.content, category=excluded.category, source=excluded.source, updated=unixepoch()
          WHERE excluded.source > facts.source",
        params![source, category, slot])?;
    Ok(())
}

pub fn search(
    db: &Connection,
    expression: &str,
    conversation: &str,
    config: &super::Settings,
    latest: usize,
    query_words: &[String],
) -> Result<Vec<Hit>> {
    let cross = config.cross_conversation;
    let mut stmt = db.prepare("
        SELECT f.id,'user-confirmed',f.content,f.updated,f.conversation, f.slot
        FROM fact_search s JOIN facts f ON f.id=s.rowid
        WHERE fact_search MATCH ?1 AND (?3 OR f.conversation=?2)
          AND (NOT ?3 OR NOT EXISTS (SELECT 1 FROM facts newer WHERE newer.slot=f.slot AND newer.source>f.source))
        ORDER BY bm25(fact_search), f.updated DESC LIMIT 24
    ")?;
    let mut hits = Vec::new();
    for row in stmt.query_map(params![expression, conversation, cross], |r| {
        read_hit(r, true)
    })? {
        hits.push(row?);
    }
    let mut stmt = db.prepare(
        "
        SELECT m.id,m.role,m.content,m.created,m.conversation,''
        FROM message_search s JOIN messages m ON m.id=s.rowid
        WHERE message_search MATCH ?1 AND (?3 OR m.conversation=?2)
          AND m.id NOT IN (SELECT id FROM messages WHERE conversation=?2 ORDER BY id DESC LIMIT ?4)
          AND NOT EXISTS (SELECT 1 FROM facts f WHERE f.source=m.id)
          AND (NOT ?3 OR NOT EXISTS (
              SELECT 1 FROM facts old JOIN facts newer ON old.slot=newer.slot AND old.source<newer.source
              WHERE old.source=m.id-CASE m.role WHEN 'assistant' THEN 1 ELSE 0 END AND old.conversation=m.conversation
          ))
        ORDER BY bm25(message_search),m.created DESC LIMIT 36
    ",
    )?;
    for row in stmt.query_map(
        params![expression, conversation, cross, latest as i64],
        |r| read_hit(r, false),
    )? {
        hits.push(row?);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let mut hits = hits
        .into_iter()
        .filter_map(|(mut hit, at, scope, fact, slot)| {
            let candidate = format!("{slot} {}", hit.content);
            let text: std::collections::HashSet<_> = super::terms(&candidate).collect();
            let matching = query_words
                .iter()
                .filter(|word| text.contains(*word))
                .count();
            let coverage = matching as f64 / query_words.len() as f64;
            if coverage < config.relevance || matching == 0 {
                return None;
            }
            let age = now.saturating_sub(at) as f64 / 86_400.0;
            hit.score = coverage
                + if fact { 0.30 } else { 0.0 }
                + if scope == conversation { 0.12 } else { 0.0 }
                + 0.08 / (1.0 + age);
            Some(hit)
        })
        .collect::<Vec<_>>();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.id.cmp(&a.id)));
    let mut seen = std::collections::HashSet::new();
    hits.retain(|hit| seen.insert(hit.content.trim().to_lowercase()));
    hits.truncate(config.max_hits);
    Ok(hits)
}

fn read_hit(
    row: &rusqlite::Row<'_>,
    fact: bool,
) -> rusqlite::Result<(Hit, i64, String, bool, String)> {
    Ok((
        Hit {
            id: row.get(0)?,
            role: row.get(1)?,
            content: row.get(2)?,
            score: 0.0,
        },
        row.get(3)?,
        row.get(4)?,
        fact,
        row.get(5)?,
    ))
}

pub fn list(db: &Connection) -> Result<Vec<Fact>> {
    let mut stmt =
        db.prepare("SELECT id,category,content FROM facts ORDER BY source DESC LIMIT 100")?;
    Ok(stmt
        .query_map([], |row| {
            Ok(Fact {
                id: row.get(0)?,
                category: row.get(1)?,
                content: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn delete(db: &mut Connection, id: i64) -> Result<bool> {
    let tx = db.transaction()?;
    let source: Option<i64> = tx
        .query_row("SELECT source FROM facts WHERE id=?", [id], |r| r.get(0))
        .optional()?;
    if let Some(source) = source {
        tx.execute(
            "UPDATE messages SET recall=0 WHERE id=?1 OR (id=?1+1 AND role='assistant')",
            [source],
        )?;
        tx.execute("DELETE FROM facts WHERE id=?", [id])?;
    }
    tx.commit()?;
    Ok(source.is_some())
}

pub fn update(db: &mut Connection, id: i64, content: &str) -> Result<bool> {
    let tx = db.transaction()?;
    let old: Option<(String, i64)> = tx
        .query_row(
            "SELECT conversation, source FROM facts WHERE id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((scope, source)) = old else {
        return Ok(false);
    };
    tx.execute(
        "UPDATE messages SET recall=0 WHERE id=?1 OR (id=?1+1 AND role='assistant')",
        [source],
    )?;
    tx.execute(
        "INSERT INTO messages(conversation,role,content) VALUES(?,'user',?)",
        params![scope, content],
    )?;
    let new = tx.last_insert_rowid();
    tx.execute(
        "UPDATE facts SET source=?,content=?,updated=unixepoch() WHERE id=?",
        params![new, content, id],
    )?;
    tx.commit()?;
    Ok(true)
}

pub fn previous_conversation(db: &Connection, scope: &str) -> Result<Vec<Hit>> {
    let mut stmt = db.prepare(
        "
        SELECT id,role,content FROM messages
        WHERE recall=1 AND conversation=(SELECT conversation FROM messages
          WHERE conversation<>? AND recall=1 ORDER BY id DESC LIMIT 1)
        ORDER BY id DESC LIMIT 2
    ",
    )?;
    let mut hits = stmt
        .query_map([scope], |r| {
            Ok(Hit {
                id: r.get(0)?,
                role: r.get(1)?,
                content: r.get(2)?,
                score: 1.0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    hits.reverse();
    Ok(hits)
}
