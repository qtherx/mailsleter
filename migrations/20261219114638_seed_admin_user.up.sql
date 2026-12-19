-- Seed default admin user (username: admin, password: admin123)
INSERT INTO users (user_id, username, password_hash)
VALUES (
    '01948000-0000-7000-8000-000000000001',
    'admin',
    '$argon2id$v=19$m=19456,t=2,p=1$PkIYaz0VEWaJcBUA8Eqz/A$DmQJe5+SmpHfKnW7bAOIg5v5OjAVvUGUYJMpeLb0VQg'
)
ON CONFLICT (username) DO UPDATE SET password_hash = EXCLUDED.password_hash;
