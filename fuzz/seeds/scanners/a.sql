-- c
BEGIN;
SELECT plan(1);
CREATE FUNCTION f() RETURNS int AS $x$ BEGIN RETURN 1; END $x$ LANGUAGE plpgsql;
SELECT is("a".b, E'c\'d', 'n') /* e /* f */ */;
ROLLBACK;
