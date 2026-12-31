"""spotify import: its songs and playlists

Revision ID: f7c2a9d1e384
Revises: e5b9d2f4a713
Create Date: 2026-12-31 18:00:00

"""
import sqlalchemy as sa
from alembic import op

# revision identifiers, used by Alembic.
revision = 'f7c2a9d1e384'
down_revision = 'e5b9d2f4a713'
branch_labels = None
depends_on = None


def upgrade():
    op.create_table(
        'spotify_songs',
        sa.Column('id', sa.Integer(), primary_key=True),
        sa.Column('user_id', sa.Integer(), sa.ForeignKey('users.id'), nullable=False),
        sa.Column('key', sa.String(), nullable=False),
        sa.Column('artist', sa.String(), nullable=False),
        sa.Column('title', sa.String(), nullable=False),
        sa.Column('album', sa.String()),
        sa.Column('track_id', sa.Integer(), sa.ForeignKey('tracks.id')),
        sa.Column('job_id', sa.Integer(), sa.ForeignKey('download_jobs.id')),
        sa.Column('missing', sa.Boolean(), nullable=False, server_default=sa.false()),
        sa.UniqueConstraint('user_id', 'key'),
    )
    op.create_index('ix_spotify_songs_user_id', 'spotify_songs', ['user_id'])
    op.create_index('ix_spotify_songs_job_id', 'spotify_songs', ['job_id'])
    op.create_table(
        'spotify_lists',
        sa.Column('id', sa.Integer(), primary_key=True),
        sa.Column('user_id', sa.Integer(), sa.ForeignKey('users.id'), nullable=False),
        sa.Column('name', sa.String(), nullable=False),
        sa.Column('playlist_id', sa.Integer(), sa.ForeignKey('playlists.id')),
        sa.Column('songs', sa.Text(), nullable=False, server_default='[]'),
        sa.UniqueConstraint('user_id', 'name'),
    )
    op.create_index('ix_spotify_lists_user_id', 'spotify_lists', ['user_id'])


def downgrade():
    op.drop_index('ix_spotify_lists_user_id', 'spotify_lists')
    op.drop_table('spotify_lists')
    op.drop_index('ix_spotify_songs_job_id', 'spotify_songs')
    op.drop_index('ix_spotify_songs_user_id', 'spotify_songs')
    op.drop_table('spotify_songs')
