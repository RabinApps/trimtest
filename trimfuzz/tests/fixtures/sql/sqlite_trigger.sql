-- The email address is optional, but the trigger's log needs one.
CREATE TABLE readers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT);
CREATE TABLE welcome (email TEXT NOT NULL);
CREATE TRIGGER greet AFTER INSERT ON readers BEGIN
  INSERT INTO welcome VALUES (new.email);
END;
