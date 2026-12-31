-- A library without mistakes.
CREATE TABLE readers (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  email TEXT NOT NULL UNIQUE CHECK (email LIKE '%_@_%'),
  kind TEXT NOT NULL DEFAULT 'adult' CONSTRAINT known_kind CHECK (kind IN ('adult', 'child')),
  photo BLOB
);
CREATE TABLE books (isbn TEXT PRIMARY KEY CHECK (length(isbn) = 13), title TEXT NOT NULL, copies INTEGER NOT NULL CHECK (copies >= 0)) STRICT;
CREATE TABLE loans (
  reader INTEGER NOT NULL REFERENCES readers ON DELETE CASCADE,
  book TEXT NOT NULL REFERENCES books (isbn),
  due DATE NOT NULL,
  back DATE,
  PRIMARY KEY (reader, book),
  CHECK (back IS NULL OR back >= '2000-01-01')
) WITHOUT ROWID;
CREATE TABLE log (id INTEGER PRIMARY KEY, what TEXT NOT NULL, title TEXT);
CREATE TRIGGER lent AFTER INSERT ON loans BEGIN
  INSERT INTO log (what, title) SELECT CASE WHEN new.back IS NULL THEN 'lent' ELSE 'back' END, title FROM books WHERE isbn = new.book;
END;
CREATE TRIGGER no_more BEFORE UPDATE OF copies ON books WHEN new.copies > 100 BEGIN
  SELECT RAISE(ABORT, 'too many');
END;
CREATE VIEW late AS SELECT email, title FROM loans JOIN readers ON id = reader JOIN books ON isbn = book WHERE back IS NULL;
