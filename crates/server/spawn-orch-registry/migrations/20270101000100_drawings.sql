-- How each kind of computer is drawn in the desktop app. HUMAN-EYES PATH.
-- Migrations are append-only: never edit this file, add a new one.
--
-- Data, like the kinds themselves: a new kind picks one of the drawings. The
-- app draws a screen on a stand for a name it does not know.
ALTER TABLE device_types ADD COLUMN drawing TEXT NOT NULL DEFAULT 'screen';

UPDATE device_types SET drawing = 'portable' WHERE device_type = 'laptop';
UPDATE device_types SET drawing = 'box'      WHERE device_type = 'server';
UPDATE device_types SET drawing = 'window'   WHERE device_type = 'vm';
UPDATE device_types SET drawing = 'board'    WHERE device_type = 'firmware_host';
