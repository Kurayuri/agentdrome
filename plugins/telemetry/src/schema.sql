CREATE TABLE IF NOT EXISTS metadata(
    id INTEGER PRIMARY KEY CHECK(id=1),
    stamp TEXT NOT NULL
);
INSERT OR IGNORE INTO metadata VALUES(1,'00000000000000000000000000000000');

CREATE TABLE IF NOT EXISTS entries(
    node TEXT NOT NULL, kind TEXT NOT NULL, app TEXT NOT NULL, id TEXT NOT NULL,
    at INTEGER NOT NULL, until INTEGER, provider TEXT NOT NULL, model TEXT NOT NULL,
    origin TEXT NOT NULL, signature TEXT NOT NULL, rank INTEGER NOT NULL,
    body TEXT NOT NULL, PRIMARY KEY(node,kind,app,id)
);
CREATE INDEX IF NOT EXISTS timeline ON entries(kind,at DESC);
CREATE INDEX IF NOT EXISTS cover ON entries(node,app,at,rank) WHERE kind='usage';
CREATE INDEX IF NOT EXISTS days ON entries(node,app,until,at) WHERE until IS NOT NULL;
CREATE INDEX IF NOT EXISTS proxy ON entries(node,app,signature,model,at) WHERE origin='proxy';

-- Compare complete source-local day intervals. Never count a rollup as
-- individual requests and never add a second source's details on top of it.
CREATE VIEW IF NOT EXISTS active_days AS
SELECT d.* FROM entries d
 WHERE d.until IS NOT NULL AND d.rank<4
 AND NOT EXISTS (
     SELECT 1 FROM entries x WHERE x.node=d.node AND x.app=d.app
       AND x.kind='usage' AND x.rank<4 AND x.rank>d.rank AND x.at>=d.at AND x.at<d.until
 )
 AND NOT EXISTS (
     SELECT 1 FROM entries x WHERE x.node=d.node AND x.app=d.app AND x.rank<4 AND x.rank>d.rank
       AND x.until IS NOT NULL AND x.at<d.until AND x.until>d.at
 );

CREATE VIEW IF NOT EXISTS reported AS
SELECT * FROM active_days
UNION ALL
-- Retained daily rows are additive, not authoritative imports. A new, late
-- event in a compacted day stays visible unless its own ID was retired.
SELECT * FROM entries WHERE kind='usage' AND rank=4
UNION ALL
SELECT e.* FROM entries e WHERE e.until IS NULL AND e.kind<>'retired' AND
 (e.kind='quota' OR (
    NOT EXISTS (
        SELECT 1 FROM active_days d WHERE d.node=e.node AND d.app=e.app
          AND d.at<=e.at AND d.until>e.at
    ) AND (e.origin<>'session' OR NOT EXISTS (
        SELECT 1 FROM entries p WHERE p.origin='proxy' AND p.node=e.node AND p.app=e.app
          AND p.signature=e.signature AND p.model=e.model AND p.at BETWEEN e.at-600 AND e.at+600
    ))
 ));

CREATE INDEX IF NOT EXISTS retained_days ON entries(node,app,origin,at) WHERE rank=4;
CREATE INDEX IF NOT EXISTS mixed_native ON entries(node,app,at)
    WHERE rank BETWEEN 1 AND 3 AND json_type(body,'$.native_history')='true';
CREATE INDEX IF NOT EXISTS unknown_coverage ON entries(node,app) WHERE kind='retired'
    AND coalesce(json_type(body,'$.metric.retired.native'),'') NOT IN ('true','false');

CREATE TABLE IF NOT EXISTS transfer(
    id INTEGER PRIMARY KEY CHECK(id=1), snapshot TEXT NOT NULL,
    total INTEGER NOT NULL, received INTEGER NOT NULL,
    digest TEXT NOT NULL, target TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS staged(
    node TEXT NOT NULL, kind TEXT NOT NULL, app TEXT NOT NULL, id TEXT NOT NULL,
    body TEXT NOT NULL, PRIMARY KEY(node,kind,app,id)
);
