-- Phone media. What a job compresses: video, heic, motion_photo or live_photo.
ALTER TABLE jobs ADD COLUMN kind TEXT NOT NULL DEFAULT 'video';
-- JSON: the job's phone options (strip_gps, live_photo, motion_photo,
-- dolby_vision, distance).
ALTER TABLE jobs ADD COLUMN options TEXT NOT NULL DEFAULT '{}';
-- A Live Photo's video: the name of its upload, cleaned. Its bytes are
-- DATA_DIR/jobs/<id>/input-video.
ALTER TABLE jobs ADD COLUMN pair_name TEXT;
-- JSON array of further results, after output.<output_ext>:
-- [{"ext": "mp4", "size": 123, "pair": true}] is output-1.mp4.
ALTER TABLE jobs ADD COLUMN extra_outputs TEXT NOT NULL DEFAULT '[]';
