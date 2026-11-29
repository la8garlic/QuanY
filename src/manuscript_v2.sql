-- 标题、排序时间和正文独立存储。迁移基稿原始字节，待写片段继续使用原坐标。
CREATE TABLE manuscript_bodies (
    note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
    body TEXT NOT NULL
);
INSERT INTO manuscript_bodies SELECT id,body FROM notes;
DROP VIEW manuscript_text;
DROP TRIGGER IF EXISTS clear_draft_pieces;
ALTER TABLE notes DROP COLUMN body;
CREATE TRIGGER clear_draft_pieces AFTER UPDATE OF body ON manuscript_bodies
BEGIN DELETE FROM draft_pieces WHERE note=NEW.note; END;
CREATE VIEW manuscript_text AS
SELECT n.id,n.title,n.label,n.modified,
       CASE WHEN EXISTS (SELECT 1 FROM draft_pieces WHERE note=n.id)
            THEN (SELECT group_concat(
                      CASE WHEN keep_bytes=0 THEN addition
                           ELSE CAST(substr(CAST(b.body AS BLOB),start_byte+1,keep_bytes) AS TEXT)||addition END,
                      '' ORDER BY part)
                  FROM draft_pieces WHERE note=n.id)
            ELSE b.body END AS body
FROM notes n JOIN manuscript_bodies b ON b.note=n.id;
PRAGMA user_version=2;
