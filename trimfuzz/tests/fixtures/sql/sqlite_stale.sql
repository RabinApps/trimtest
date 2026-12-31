-- The table of the log is gone, and one trigger still writes to it when a book is lost.
CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT NOT NULL, lost INTEGER NOT NULL DEFAULT 0 CHECK (lost IN (0, 1)));
CREATE TABLE losses (book INTEGER);
CREATE TRIGGER lost AFTER UPDATE OF lost ON books BEGIN
  INSERT INTO losses VALUES (new.id);
END;
DROP TABLE losses;
