ALTER TABLE jobs ADD COLUMN park_cause TEXT CHECK (park_cause IN ('park', 'lost', 'stopped'));
UPDATE jobs
   SET park_cause = CASE
           WHEN substr(note, 1, 6) = 'lost: ' THEN 'lost'
           WHEN note = 'stopped by its session' THEN 'stopped'
           ELSE 'park'
       END
 WHERE state = 'parked';
