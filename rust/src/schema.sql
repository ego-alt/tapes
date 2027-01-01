-- The database as Tapes makes it on first start (the schema the Python app left, at its last
-- Alembic revision f7c2a9d1e384). Run on every start; it only creates what isn't there.
CREATE TABLE IF NOT EXISTS tracks (
	id INTEGER NOT NULL, 
	file_path VARCHAR NOT NULL, 
	file_hash VARCHAR, 
	title VARCHAR NOT NULL, 
	artist VARCHAR, 
	album VARCHAR, 
	source_url VARCHAR, 
	needs_llm BOOLEAN DEFAULT 0, 
	fingerprint TEXT, 
	track_no INTEGER, 
	duration_s FLOAT, 
	bitrate INTEGER, 
	size_bytes INTEGER, 
	has_cover BOOLEAN, 
	mtime FLOAT, 
	added_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	deleted_at DATETIME, loudness_lufs FLOAT, true_peak_db FLOAT, album_loudness_lufs FLOAT, album_peak_db FLOAT, sample_rate INTEGER, enc_delay INTEGER, enc_padding INTEGER, audio_samples INTEGER, audio_analyzed_at DATETIME, year INTEGER, disc_no INTEGER, genre VARCHAR, 
	PRIMARY KEY (id), 
	UNIQUE (file_path)
);
CREATE TABLE IF NOT EXISTS users (
	id INTEGER NOT NULL, 
	username VARCHAR NOT NULL, 
	password_hash VARCHAR, 
	created_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	PRIMARY KEY (id), 
	UNIQUE (username)
);
CREATE TABLE IF NOT EXISTS playback_sessions (
	user_id INTEGER NOT NULL, 
	context VARCHAR NOT NULL, 
	queue_json TEXT, 
	cursor INTEGER, 
	position_s FLOAT, 
	updated_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	PRIMARY KEY (user_id, context), 
	FOREIGN KEY(user_id) REFERENCES users (id)
);
CREATE TABLE IF NOT EXISTS playlists (
	id INTEGER NOT NULL, 
	user_id INTEGER NOT NULL, 
	name VARCHAR NOT NULL, 
	created_at DATETIME DEFAULT (CURRENT_TIMESTAMP), deleted_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(user_id) REFERENCES users (id)
);
-- Every listen: in Tapes, or before it elsewhere (a Spotify export, brought in by a script
-- outside the app). track_id is the library song. A play without one (a song not in the
-- library, or no longer, an episode, an audiobook chapter) names what was played itself.
-- The app links the imported ones to library songs as it starts and after each rip. The app
-- counts the plays with a track_id.
CREATE TABLE IF NOT EXISTS plays (
	id INTEGER NOT NULL, 
	user_id INTEGER NOT NULL, 
	played_at DATETIME DEFAULT (CURRENT_TIMESTAMP) NOT NULL, 
	track_id INTEGER, 
	source VARCHAR DEFAULT 'tapes' NOT NULL, 
	source_id VARCHAR, 
	kind VARCHAR DEFAULT 'song' NOT NULL, 
	title VARCHAR, 
	artist VARCHAR, 
	album VARCHAR, 
	ms_played INTEGER, 
	PRIMARY KEY (id), 
	UNIQUE (user_id, source, source_id, played_at), 
	FOREIGN KEY(user_id) REFERENCES users (id), 
	FOREIGN KEY(track_id) REFERENCES tracks (id)
);
-- The shortlist's ranking: what the Spotify plays add up to, per song and per album. Made
-- again when plays are linked (linking.rs), so showing it never adds up every play.
CREATE TABLE IF NOT EXISTS history (
	user_id INTEGER NOT NULL, 
	kind VARCHAR NOT NULL, 
	artist VARCHAR NOT NULL, 
	name VARCHAR NOT NULL, 
	plays INTEGER NOT NULL, 
	plays_owned INTEGER NOT NULL, 
	songs INTEGER NOT NULL, 
	since VARCHAR NOT NULL, 
	PRIMARY KEY (user_id, kind, artist, name), 
	FOREIGN KEY(user_id) REFERENCES users (id)
);
-- Shortlist rows you've said you already have ("Have it"): out of the shortlist for good.
CREATE TABLE IF NOT EXISTS dismissals (
	user_id INTEGER NOT NULL, 
	kind VARCHAR NOT NULL, 
	key VARCHAR NOT NULL, 
	PRIMARY KEY (user_id, kind, key), 
	FOREIGN KEY(user_id) REFERENCES users (id)
);
CREATE TABLE IF NOT EXISTS shows (
	id INTEGER NOT NULL, 
	user_id INTEGER NOT NULL, 
	title VARCHAR NOT NULL, 
	source_type VARCHAR NOT NULL, 
	source_url VARCHAR NOT NULL, 
	channel_id VARCHAR, 
	description TEXT, 
	has_image BOOLEAN, 
	created_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	last_refreshed_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(user_id) REFERENCES users (id)
);
CREATE TABLE IF NOT EXISTS episodes (
	id INTEGER NOT NULL, 
	user_id INTEGER NOT NULL, 
	show_id INTEGER, 
	guid VARCHAR, 
	title VARCHAR NOT NULL, 
	source_url VARCHAR NOT NULL, 
	source_type VARCHAR NOT NULL, 
	channel_id VARCHAR, 
	file_path VARCHAR, 
	status VARCHAR NOT NULL, 
	duration_s FLOAT, 
	description TEXT, 
	published_at DATETIME, 
	added_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	position_s FLOAT, 
	played BOOLEAN, hidden_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(user_id) REFERENCES users (id), 
	FOREIGN KEY(show_id) REFERENCES shows (id)
);
CREATE TABLE IF NOT EXISTS playlist_tracks (
	id INTEGER NOT NULL, 
	playlist_id INTEGER NOT NULL, 
	track_id INTEGER NOT NULL, 
	position INTEGER NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(playlist_id) REFERENCES playlists (id), 
	FOREIGN KEY(track_id) REFERENCES tracks (id)
);
CREATE TABLE IF NOT EXISTS download_jobs (
	id INTEGER NOT NULL, 
	user_id INTEGER NOT NULL, 
	url VARCHAR NOT NULL, 
	status VARCHAR NOT NULL, 
	progress FLOAT, 
	message VARCHAR, 
	kind VARCHAR DEFAULT 'music' NOT NULL, 
	track_id INTEGER, 
	playlist_id INTEGER, 
	episode_id INTEGER, 
	created_at DATETIME DEFAULT (CURRENT_TIMESTAMP), 
	outcome VARCHAR, 
	finished_at DATETIME, 
	dismissed BOOLEAN DEFAULT 0, source_playlist TEXT, playlist_index INTEGER, 
	PRIMARY KEY (id), 
	FOREIGN KEY(user_id) REFERENCES users (id), 
	FOREIGN KEY(track_id) REFERENCES tracks (id), 
	FOREIGN KEY(playlist_id) REFERENCES playlists (id), 
	FOREIGN KEY(episode_id) REFERENCES episodes (id)
);
CREATE INDEX IF NOT EXISTS ix_tracks_deleted_at ON tracks (deleted_at);
CREATE INDEX IF NOT EXISTS ix_tracks_album ON tracks (album);
CREATE INDEX IF NOT EXISTS ix_tracks_source_url ON tracks (source_url);
CREATE INDEX IF NOT EXISTS ix_tracks_file_hash ON tracks (file_hash);
CREATE INDEX IF NOT EXISTS ix_tracks_artist ON tracks (artist);
CREATE INDEX IF NOT EXISTS ix_playlists_user_id ON playlists (user_id);
CREATE INDEX IF NOT EXISTS ix_plays_user_id_played_at ON plays (user_id, played_at);
CREATE INDEX IF NOT EXISTS ix_plays_track_id ON plays (track_id);
CREATE INDEX IF NOT EXISTS ix_plays_counts ON plays (user_id, track_id, played_at) WHERE track_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_history_plays ON history (user_id, kind, plays);
CREATE INDEX IF NOT EXISTS ix_plays_shortlist ON plays (user_id, source, kind, artist, title, album, played_at, source_id, track_id);
CREATE INDEX IF NOT EXISTS ix_shows_user_id ON shows (user_id);
CREATE INDEX IF NOT EXISTS ix_shows_channel_id ON shows (channel_id);
CREATE INDEX IF NOT EXISTS ix_episodes_guid ON episodes (guid);
CREATE INDEX IF NOT EXISTS ix_episodes_user_id ON episodes (user_id);
CREATE INDEX IF NOT EXISTS ix_episodes_show_id ON episodes (show_id);
CREATE INDEX IF NOT EXISTS ix_episodes_played ON episodes (played);
CREATE INDEX IF NOT EXISTS ix_episodes_published_at ON episodes (published_at);
CREATE INDEX IF NOT EXISTS ix_playlist_tracks_playlist_id ON playlist_tracks (playlist_id);
CREATE INDEX IF NOT EXISTS ix_download_jobs_user_id ON download_jobs (user_id);
CREATE INDEX IF NOT EXISTS ix_download_jobs_created_at ON download_jobs (created_at);
CREATE INDEX IF NOT EXISTS ix_download_jobs_finished_at ON download_jobs (finished_at);
CREATE INDEX IF NOT EXISTS ix_playlists_deleted_at ON playlists (deleted_at);
