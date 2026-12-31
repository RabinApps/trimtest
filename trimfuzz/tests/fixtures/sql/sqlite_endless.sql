-- Counts the days between two dates, and never ends when a step is zero.
CREATE TABLE plans (id INTEGER PRIMARY KEY, step INTEGER NOT NULL CHECK (step >= 0));
CREATE VIEW visits AS SELECT id, (WITH RECURSIVE day (n) AS (SELECT 0 UNION ALL SELECT n + step FROM day WHERE n < 30) SELECT count(*) FROM day) AS days FROM plans;
