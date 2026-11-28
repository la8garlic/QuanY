//! 自动快照在原稿改写事务中完成；同一篇的连续输入每十分钟保留一次旧稿。
use crate::{commands::query, storage::Library};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::sync::{atomic::Ordering, Arc};
use tauri::State;

pub fn checkpoint(db: &Connection, id: i64, force: bool) -> rusqlite::Result<()> {
    let inserted=db.execute("INSERT INTO revisions(note,title,body,written)
        SELECT id,title,body,modified FROM manuscript_text AS n WHERE id=?1 AND (title<>'' OR body<>'')
        AND (?2 OR NOT EXISTS(SELECT 1 FROM revisions WHERE note=?1 AND created>unixepoch()-600))
        AND NOT EXISTS(SELECT 1 FROM revisions r WHERE r.seq=(SELECT max(seq) FROM revisions WHERE note=?1)
                       AND r.title=n.title AND r.body=n.body)",params![id,force])?;
    if inserted > 0 {
        db.execute(
            "DELETE FROM revisions WHERE note=?1 AND seq NOT IN
        (SELECT seq FROM revisions WHERE note=?1 ORDER BY seq DESC LIMIT 40)",
            [id],
        )?;
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Written {
    title: String,
    body: String,
}
#[derive(Serialize)]
pub struct Revision {
    seq: i64,
    written: i64,
    title: String,
}
#[derive(Serialize)]
pub struct Hit {
    id: i64,
    title: String,
    modified: i64,
    snippet: String,
}

/// 按 Unicode 简单大小写折叠查找字面文本，使用原文偏移截取预览。
#[tauri::command]
pub fn next_search(state: State<'_, Library>) -> u64 {
    state.search_generation.fetch_add(1, Ordering::Relaxed) + 1
}

#[tauri::command]
pub async fn search_notes(
    term: String,
    generation: u64,
    state: State<'_, Library>,
) -> Result<Vec<Hit>, String> {
    let path = state.search_path.clone();
    let latest = Arc::clone(&state.search_generation);
    tauri::async_runtime::spawn_blocking(move || -> crate::files::Result<Vec<Hit>> {
        if latest.load(Ordering::Relaxed) != generation {
            return Ok(Vec::new());
        }
        let pattern = regex::RegexBuilder::new(&regex::escape(&term))
            .case_insensitive(true)
            .build()?;
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let ids = db
            .prepare("SELECT id FROM visible_catalog ORDER BY modified DESC,id DESC")?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // 每篇单独持有读锁；在两篇之间取消过时的检索或让保存事务提交。
        let mut stmt = db.prepare(
            "SELECT id,label,modified,title,body FROM manuscript_text
            WHERE id=?1 AND id NOT IN (SELECT note FROM hidden_notes)",
        )?;
        let mut hits = Vec::new();
        for id in ids {
            if latest.load(Ordering::Relaxed) != generation {
                return Ok(Vec::new());
            }
            let mut rows = stmt.query([id])?;
            let Some(row) = rows.next()? else { continue };
            let body = row.get_ref(4)?.as_str()?;
            let start = match pattern.find(body) {
                Some(hit) => body[..hit.start()]
                    .char_indices()
                    .rev()
                    .nth(11)
                    .map_or(0, |(i, _)| i),
                None if pattern.is_match(row.get_ref(3)?.as_str()?) => 0,
                None => continue,
            };
            hits.push(Hit {
                id: row.get(0)?,
                title: row.get(1)?,
                modified: row.get(2)?,
                snippet: body[start..].chars().take(80).collect(),
            });
        }
        Ok(hits)
    })
    .await
    .expect("检索线程异常退出")
    .map_err(|e| e.to_string())
}

/// 只读参考稿，不改变下次启动时的当前稿件。
#[tauri::command]
pub async fn reference_note(id: i64, state: State<'_, Library>) -> Result<Written, String> {
    query(&state, |db| {
        Ok(db.query_row(
            "SELECT title,body FROM manuscript_text WHERE id=?1",
            [id],
            |r| {
                Ok(Written {
                    title: r.get(0)?,
                    body: r.get(1)?,
                })
            },
        )?)
    })
}

/// 获取历史目录，正文仅在用户选中版本时加载。
#[tauri::command]
pub async fn revisions(id: i64, state: State<'_, Library>) -> Result<Vec<Revision>, String> {
    query(&state, |db| {
        let mut stmt =
            db.prepare("SELECT seq,written,title FROM revisions WHERE note=?1 ORDER BY seq DESC")?;
        let rows = stmt.query_map([id], |r| {
            Ok(Revision {
                seq: r.get(0)?,
                written: r.get(1)?,
                title: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

/// 校验版本归属，避免切换文稿后误取其他篇的正文。
#[tauri::command]
pub async fn revision_text(
    id: i64,
    seq: i64,
    state: State<'_, Library>,
) -> Result<Written, String> {
    query(&state, |db| {
        Ok(db.query_row(
            "SELECT title,body FROM revisions WHERE note=?1 AND seq=?2",
            params![id, seq],
            |r| {
                Ok(Written {
                    title: r.get(0)?,
                    body: r.get(1)?,
                })
            },
        )?)
    })
}

/// 手动留版和恢复前的存档共用这一事务。
#[tauri::command]
pub async fn mark_version(id: i64, state: State<'_, Library>) -> Result<(), String> {
    query(&state, |db| {
        let tx = db.transaction()?;
        checkpoint(&tx, id, true)?;
        tx.commit()?;
        Ok(())
    })
}
