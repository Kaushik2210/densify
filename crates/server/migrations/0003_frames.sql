-- Before/after comparison images, saved when a job finishes. JSON array of
-- {"at": seconds into the video, or null for a photo}; pair n is
-- DATA_DIR/jobs/<id>/frames/<n>-before.png and <n>-after.png.
ALTER TABLE jobs ADD COLUMN frames TEXT NOT NULL DEFAULT '[]';
