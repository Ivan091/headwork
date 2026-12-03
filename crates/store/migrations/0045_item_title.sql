ALTER TABLE backlog_items ADD COLUMN title TEXT NOT NULL DEFAULT '';

UPDATE backlog_items
SET title = CASE
    WHEN length(clause) <= 70 THEN clause
    ELSE rtrim(substr(clause, 1, 69)) || char(8230)
END
FROM (
    SELECT id AS clause_id,
           rtrim(substr(trim(text), 1, CASE WHEN cut > 1 THEN cut - 1 ELSE length(trim(text)) END), '.;, ') AS clause
    FROM (
        SELECT id, text,
               min(
                   instr(trim(text) || ' ' || char(8212) || ' ', ' ' || char(8212) || ' '),
                   instr(trim(text) || ' ' || char(8211) || ' ', ' ' || char(8211) || ' '),
                   instr(trim(text) || '. ', '. '),
                   instr(trim(text) || '; ', '; '),
                   instr(trim(text) || ' (', ' (')
               ) AS cut
        FROM backlog_items
    )
)
WHERE id = clause_id;
