WITH pipeline AS (
    INSERT INTO pipelines(name) VALUES ('Воронка — новые лиды') RETURNING id
)
INSERT INTO stages(pipeline_id, name, color, sort_order, kind)
SELECT pipeline.id, stage.* FROM pipeline CROSS JOIN (VALUES
    ('Новый лид', '#f6ef9c', 0, 'active'),
    ('Взят в работу', '#f5e768', 1, 'active'),
    ('Лид квалифицирован', '#ecd679', 2, 'active'),
    ('Встреча назначена', '#bcd3f6', 3, 'active'),
    ('Встреча проведена + КП отправлено', '#a8d8e4', 4, 'active'),
    ('Переговоры', '#b9d5ef', 5, 'active'),
    ('Отправлен счёт', '#cdbfe9', 6, 'active'),
    ('Согласование договора', '#b7d9b1', 7, 'active'),
    ('Успешно реализовано', '#a9ddb1', 8, 'won'),
    ('Закрыто и не реализовано', '#e8b7b7', 9, 'lost')
) AS stage(name, color, sort_order, kind);
