"""track year, disc number and genre

Revision ID: e5b9d2f4a713
Revises: d41f7b2c9e10
Create Date: 2026-12-31 12:00:00

"""
import sqlalchemy as sa
from alembic import op

# revision identifiers, used by Alembic.
revision = 'e5b9d2f4a713'
down_revision = 'd41f7b2c9e10'
branch_labels = None
depends_on = None

COLUMNS = [
    ('year', sa.Integer()),
    ('disc_no', sa.Integer()),
    ('genre', sa.String()),
]


def upgrade():
    with op.batch_alter_table('tracks', schema=None) as batch_op:
        for name, type_ in COLUMNS:
            batch_op.add_column(sa.Column(name, type_, nullable=True))


def downgrade():
    with op.batch_alter_table('tracks', schema=None) as batch_op:
        for name, _ in reversed(COLUMNS):
            batch_op.drop_column(name)
