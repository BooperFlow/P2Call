# Настройка Supabase для P2Call

Инструкция для агента с браузером. Проект Supabase уже создан, вход в аккаунт выполнен.
Работа занимает несколько минут.

Если сервер нужен на своём компьютере, а не в облаке, смотри [README](../README.md#свой-сервер).

## Правила

1. Работай только в том проекте, который назвал владелец. Если проектов несколько и неясно, какой нужен, спроси.
   Другие проекты не открывай и не меняй.
2. Перед началом посмотри **Table Editor**, схему `public`, и **Authentication → Users**. Если там уже есть чужие
   таблицы или пользователи, остановись и спроси: проект должен быть пустым.
3. Ключ `secret` (`sb_secret_…`), старый ключ `service_role` и пароль базы не открывай, не копируй и никому не передавай.
   P2Call они не нужны.
4. Адрес проекта и публичный ключ отдай **только владельцу в личном чате**. Не публикуй их на GitHub, в issues,
   документах и на других сайтах.
5. Ничего не покупай и не меняй тариф. Хватает бесплатного.
6. Если экран выглядит не так, как описано, найди настройку по смыслу. Если SQL вернул ошибку, не исправляй его сам:
   передай владельцу текст ошибки.

## Шаг 1. База

1. Открой файл и скопируй его целиком:
   <https://raw.githubusercontent.com/BooperFlow/P2Call/main/supabase/migrations/20261225000000_p2call.sql>
2. В проекте открой **SQL Editor → New query**, вставь текст и нажми **Run**.
3. Supabase предупредит о «destructive operations»: в файле есть `drop trigger if exists`, `drop policy if exists`, `drop function if exists` и удаление
   старого ящика для писем (`drop table if exists p2call.mailbox`): сообщения давно идут мимо базы. Они касаются только объектов самого P2Call. Подтверди запуск.
   Если предложат включить RLS, соглашаться не нужно: файл включает его сам.
   Если предупреждения нет, это тоже нормально.
4. Должно получиться `Success. No rows returned`. Файл можно запускать повторно, данные он не стирает.

### Если P2Call здесь уже работал

Нужно только обновление: выполни шаг 1 и шаг 5, остальные настройки не трогай. Правило о пустом проекте тогда не
действует: таблицы `p2call` и пользователи `…@p2call.invalid` должны остаться. Ничего не удаляй. Адрес и ключ
прежние, шаг 6 не нужен: сообщи владельцу результат запуска и сколько строк проверки дали `true`.

Если открыть ссылку из шага 1 не получается, попроси у владельца текст файла и вставь его без изменений. После
обновления до 0.11.0 напомни владельцу: сначала обновить приложение на всех устройствах, потом менять пароль.

## Шаг 2. Вход

**Authentication → Sign In / Providers**:

| Настройка | Значение |
| --- | --- |
| Allow new users to sign up | включено |
| Allow anonymous sign-ins | выключено |
| Confirm email | **выключено** |
| Провайдер Email | включён |
| Email → Minimum password length | 8 |
| Phone, Google и все остальные провайдеры | выключены |

Почта пользователям не нужна. P2Call входит по логину, а вместо адреса подставляет `логин@p2call.invalid`:
писем туда не бывает. Если оставить **Confirm email** включённым, зарегистрироваться не сможет никто.

Нажми **Save** в каждом изменённом разделе.

## Шаг 3. Realtime

**Realtime → Settings**:

- **Enable Realtime service** — включено;
- **Allow public access** — **выключено**. Тогда каналы слушают только те, кому это разрешает база.

Сохрани.

## Шаг 4. Data API

**Project Settings → Data API** (или **Integrations → Data API**):

- Data API включён;
- в **Exposed schemas** есть `public`;
- схемы `p2call` там **нет**. Не добавляй её.

## Шаг 5. Проверка

Выполни в SQL Editor:

```sql
select 'функции на месте' as check,
  public.p2call_version() = 1 and to_regprocedure('public.rename_channel(uuid, text)') is not null
    and to_regprocedure('public.set_server_face(uuid, text)') is not null
    and to_regprocedure('p2call.topic(uuid)') is not null
    and to_regprocedure('public.my_grants(uuid)') is not null
    and to_regprocedure('public.set_notebook(bigint, bigint, text)') is not null
    and to_regprocedure('public.signal_relay(uuid, uuid, jsonb)') is not null as ok
union all
select 'все таблицы закрыты RLS', count(*) = 13 and bool_and(c.relrowsecurity)
from pg_class c where c.relnamespace = 'p2call'::regnamespace and c.relkind = 'r'
union all
select 'таблицы недоступны приложениям', not bool_or(
  has_table_privilege('anon', c.oid, 'select, insert, update, delete')
  or has_table_privilege('authenticated', c.oid, 'select, insert, update, delete'))
from pg_class c where c.relnamespace = 'p2call'::regnamespace and c.relkind = 'r'
union all
select 'без входа ничего не вызвать', not has_function_privilege('anon', 'public.my_servers()', 'execute')
union all
select 'после входа функции работают', has_function_privilege('authenticated', 'public.my_servers()', 'execute')
union all
select 'вход только по логину', count(*) = 2
from pg_trigger where tgrelid = 'auth.users'::regclass and tgname in ('p2call_new_user', 'p2call_keep_login')
union all
select 'каналы Realtime под охраной', count(*) = 2
from pg_policies where schemaname = 'realtime' and tablename = 'messages' and policyname like 'p2call:%';
```

Во всех семи строках в столбце `ok` должно быть `true`.

## Шаг 6. Что отдать владельцу

В **Project Settings → API Keys** возьми ключ **Publishable** (`sb_publishable_…`), а в **Project Settings → Data API**
адрес **Project URL**. Отправь владельцу лично:

```
Адрес: https://….supabase.co
Публичный ключ: sb_publishable_…
Проверка: семь из семи true
Подтверждение почты: выключено
Публичный доступ Realtime: выключен
```

Публичный ключ не открывает базу: без входа по нему можно узнать только версию схемы и зарегистрироваться.
Но с ним на сервере может завести аккаунт кто угодно, поэтому его дают только своим.

## По желанию: TURN

P2Call соединяет людей напрямую. В некоторых мобильных и корпоративных сетях это невозможно, и нужен посредник, TURN. Подойдёт и [P2Call Media](https://github.com/BooperFlow/P2Call-Media) с постоянным адресом: он ещё и раздаёт стримы. Его ссылка `turn:логин:пароль@адрес` содержит всё, что нужно ниже, а порт по умолчанию 3478.
Настраивай его, только если владелец сам дал данные TURN-сервера. Выполни в SQL Editor, подставив их:

```
insert into p2call.settings (key, value) values ('ice', '[
  {"host": "stun.l.google.com:19302"},
  {"host": "turn.example.com:3478", "username": "…", "password": "…"}
]') on conflict (key) do update set value = excluded.value;
```

Логин и пароль посредника получит каждый участник базы. Строку со `stun.l.google.com` оставь: по ней устройства
узнают свой внешний адрес. Содержимое разговора посредник не видит: оно зашифровано между устройствами.

Убрать назначенный TURN:

```
delete from p2call.settings where key = 'ice';
```
