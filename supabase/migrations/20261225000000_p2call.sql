-- P2Call: серверная часть. Файл можно выполнять повторно: данные он не трогает.
--
-- Сервер знакомит людей и передаёт запечатанные сигналы, по которым устройства находят друг
-- друга. Сообщения через него не ходят совсем, а сигналы он прочитать не может.
--
-- Правило одно: таблицы закрыты для всех, а работать с ними можно только через функции ниже.
-- Каждая функция сама проверяет, кто её зовёт и на что он имеет право.

create extension if not exists pgcrypto with schema extensions;

create schema if not exists p2call;
revoke all on schema p2call from public, anon, authenticated;

-- ------------------------------------------------------------------ таблицы

create table if not exists p2call.profiles (
  id uuid primary key references auth.users on delete cascade,
  username text not null unique check (username ~ '^[a-z0-9_.]{3,24}$'),
  name text not null check (char_length(name) between 1 and 40),
  created_at timestamptz not null default now()
);

-- Открытый ключ устройства. Закрытый устройство не покидает.
create table if not exists p2call.devices (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null references p2call.profiles on delete cascade,
  public_key text not null unique check (public_key ~ '^[A-Za-z0-9+/]{43}=$'),
  created_at timestamptz not null default now(),
  seen_at timestamptz not null default now()
);
create index if not exists devices_user on p2call.devices (user_id);

create table if not exists p2call.servers (
  id uuid primary key default gen_random_uuid(),
  name text not null check (char_length(name) between 1 and 60),
  owner_id uuid not null references p2call.profiles on delete cascade,
  invite text not null unique default encode(extensions.gen_random_bytes(10), 'hex'),
  created_at timestamptz not null default now()
);
create index if not exists servers_owner on p2call.servers (owner_id);
-- Меняется, когда кого-то исключают: без нового номера он не найдёт канал, где видно, кто на связи.
alter table p2call.servers add column if not exists room uuid;
-- Номер ключа сервера; ноль — ключа ещё нет. Сам ключ знают только участники: им закрыты названия,
-- и по нему же они отличают своих от тех, кого вписали в базу.
alter table p2call.servers add column if not exists epoch integer not null default 0;
alter table p2call.servers drop constraint if exists servers_name_check;
alter table p2call.servers add constraint servers_name_check
  check (char_length(name) between 1 and 60
    or char_length(name) <= 500 and name ~ '^p2c1\.[A-Za-z0-9+/=]+$');
-- Отпечаток картинки сервера. Сама она ходит между участниками, а здесь её нет.
alter table p2call.servers add column if not exists face text
  constraint servers_face_check check (face ~ '^[0-9a-f]{64}$');

create table if not exists p2call.members (
  server_id uuid not null references p2call.servers on delete cascade,
  user_id uuid not null references p2call.profiles on delete cascade,
  joined_at timestamptz not null default now(),
  primary key (server_id, user_id)
);
create index if not exists members_user on p2call.members (user_id);

create table if not exists p2call.channels (
  id uuid primary key default gen_random_uuid(),
  server_id uuid not null references p2call.servers on delete cascade,
  name text not null check (char_length(name) between 1 and 60),
  kind text not null check (kind in ('text', 'voice')),
  created_at timestamptz not null default now()
);
create index if not exists channels_server on p2call.channels (server_id);
alter table p2call.channels drop constraint if exists channels_name_check;
alter table p2call.channels add constraint channels_name_check
  check (char_length(name) between 1 and 60
    or char_length(name) <= 500 and name ~ '^p2c1\.[A-Za-z0-9+/=]+$');

-- Пропуска: чем устройство доказало остальным, что знает ключ сервера.
create table if not exists p2call.passes (
  server_id uuid not null references p2call.servers on delete cascade,
  device_id uuid not null references p2call.devices on delete cascade,
  pass text not null check (pass ~ '^[A-Za-z0-9+/]{22}==$'),
  primary key (server_id, device_id)
);

-- Ключ сервера, запечатанный для одного устройства: он ждёт здесь, пока устройство не в сети.
create table if not exists p2call.grants (
  server_id uuid not null references p2call.servers on delete cascade,
  device_id uuid not null references p2call.devices on delete cascade,
  epoch integer not null,
  from_device uuid not null references p2call.devices on delete cascade,
  box text not null check (char_length(box) between 1 and 2000),
  primary key (server_id, device_id, epoch)
);
create index if not exists grants_device on p2call.grants (device_id);

-- Когда-то сообщения ждали получателя здесь. С версии 0.3 они идут между устройствами, а открытый
-- ящик позволял любому участнику заполнить всю базу, поэтому его больше нет.
drop function if exists public.send_messages(uuid, uuid, jsonb);
drop function if exists public.fetch_mail(uuid);
drop function if exists public.ack_mail(uuid, uuid[]);
drop table if exists p2call.mailbox cascade;

create table if not exists p2call.blocks (
  user_id uuid not null references p2call.profiles on delete cascade,
  blocked_id uuid not null references p2call.profiles on delete cascade,
  primary key (user_id, blocked_id)
);

-- С кем человек переписывается: чтобы на новом устройстве знакомые были на месте.
create table if not exists p2call.contacts (
  user_id uuid not null references p2call.profiles on delete cascade,
  contact_id uuid not null references p2call.profiles on delete cascade,
  added_at timestamptz not null default now(),
  primary key (user_id, contact_id),
  check (user_id <> contact_id)
);

-- То же, но закрыто паролем человека: базе видны только размер и время перемен. Кто завёл такой
-- список, у того открытый пуст.
create table if not exists p2call.notebook (
  user_id uuid primary key references p2call.profiles on delete cascade,
  version bigint not null check (version > 0),
  sealed text not null check (length(sealed) <= 600000 and sealed ~ '^[A-Za-z0-9+/_=-]+$'),
  changed_at timestamptz not null default now()
);

-- Помощники: кто согласен передавать чужие запечатанные письма. Остальные видят только одноразовое
-- имя и одноразовый ключ: ни человека, ни его устройства по ним не узнать.
create table if not exists p2call.relays (
  device_id uuid primary key references p2call.devices on delete cascade,
  token uuid not null unique default gen_random_uuid(),
  public_key text not null check (public_key ~ '^[A-Za-z0-9+/]{43}=$'),
  seen_at timestamptz not null default now()
);
create index if not exists relays_seen on p2call.relays (seen_at);

create table if not exists p2call.spending (
  user_id uuid not null references p2call.profiles on delete cascade,
  bucket text not null,
  started_at timestamptz not null default now(),
  used integer not null default 0,
  primary key (user_id, bucket)
);

-- Настройки для приложений. `ice` — свои STUN/TURN-серверы, если они нужны.
create table if not exists p2call.settings (
  key text primary key,
  value jsonb not null
);

-- Второй замок на случай, если кто-нибудь откроет схему наружу: RLS без единого разрешения.
alter table p2call.profiles enable row level security;
alter table p2call.devices enable row level security;
alter table p2call.servers enable row level security;
alter table p2call.members enable row level security;
alter table p2call.channels enable row level security;
alter table p2call.passes enable row level security;
alter table p2call.grants enable row level security;
alter table p2call.blocks enable row level security;
alter table p2call.contacts enable row level security;
alter table p2call.notebook enable row level security;
alter table p2call.relays enable row level security;
alter table p2call.spending enable row level security;
alter table p2call.settings enable row level security;
revoke all on all tables in schema p2call from public, anon, authenticated;

-- ------------------------------------------------------------------ вход

-- Вход только по логину. Supabase требует почту, поэтому приложение подставляет адрес в зоне
-- .invalid: она зарезервирована стандартом, и письма туда не уходят. Настоящую почту не примем.
create or replace function p2call.on_new_user() returns trigger
language plpgsql security definer set search_path = '' as $$
declare
  login text := split_part(coalesce(new.email, ''), '@', 1);
begin
  if coalesce(new.email, '') !~ '^[a-z0-9_.]{3,24}@p2call\.invalid$' then
    raise exception 'p2call: only logins are allowed';
  end if;
  insert into p2call.profiles (id, username, name) values (new.id, login, login);
  return new;
end $$;

drop trigger if exists p2call_new_user on auth.users;
create trigger p2call_new_user after insert on auth.users
  for each row execute function p2call.on_new_user();

-- Логин закреплён за человеком навсегда, иначе его можно было бы перехватить.
create or replace function p2call.on_email_change() returns trigger
language plpgsql security definer set search_path = '' as $$
begin
  if new.email is distinct from old.email then
    raise exception 'p2call: login cannot be changed';
  end if;
  return new;
end $$;

drop trigger if exists p2call_keep_login on auth.users;
create trigger p2call_keep_login before update of email on auth.users
  for each row execute function p2call.on_email_change();

-- ------------------------------------------------------------------ проверки

create or replace function p2call.me() returns uuid
language plpgsql stable security definer set search_path = '' as $$
declare
  who uuid := (select auth.uid());
begin
  if who is null or not exists (select 1 from p2call.profiles p where p.id = who) then
    raise exception 'unauthorized' using errcode = '42501';
  end if;
  return who;
end $$;

create or replace function p2call.own_device(p_device uuid) returns void
language plpgsql stable security definer set search_path = '' as $$
begin
  if not exists (
    select 1 from p2call.devices d where d.id = p_device and d.user_id = p2call.me()
  ) then
    raise exception 'unknown_device' using errcode = '42501';
  end if;
end $$;

create or replace function p2call.is_member(p_server uuid, p_user uuid) returns boolean
language sql stable security definer set search_path = '' as $$
  select exists (
    select 1 from p2call.members m where m.server_id = p_server and m.user_id = p_user
  )
$$;

create or replace function p2call.own_server(p_server uuid) returns void
language plpgsql stable security definer set search_path = '' as $$
begin
  if not exists (
    select 1 from p2call.servers s where s.id = p_server and s.owner_id = p2call.me()
  ) then
    raise exception 'owner_only' using errcode = '42501';
  end if;
end $$;

-- Не больше `p_limit` действий за `p_seconds`: один человек не должен мешать остальным.
create or replace function p2call.spend(p_bucket text, p_cost integer, p_limit integer, p_seconds integer)
returns void
language plpgsql security definer set search_path = '' as $$
declare
  total integer;
begin
  insert into p2call.spending as s (user_id, bucket, started_at, used)
  values (p2call.me(), p_bucket, now(), p_cost)
  on conflict (user_id, bucket) do update set
    used = case when s.started_at < now() - make_interval(secs => p_seconds)
      then p_cost else s.used + p_cost end,
    started_at = case when s.started_at < now() - make_interval(secs => p_seconds)
      then now() else s.started_at end
  returning s.used into total;
  if total > p_limit then
    raise exception 'too_fast' using errcode = '54000';
  end if;
end $$;

-- Канал Realtime, где отмечаются участники сервера.
create or replace function p2call.topic(p_server uuid) returns text
language sql stable security definer set search_path = '' as $$
  select 'server:' || s.id::text || coalesce(':' || s.room::text, '')
  from p2call.servers s where s.id = p_server
$$;

-- Кому какой канал Realtime можно слушать: свой личный и серверов, где человек состоит.
create or replace function p2call.may_listen(p_topic text) returns boolean
language sql stable security definer set search_path = '' as $$
  select case
    when p_topic = 'user:' || (select auth.uid())::text then true
    when p_topic like 'server:%' then exists (
      select 1 from p2call.members m
      where m.user_id = (select auth.uid()) and p2call.topic(m.server_id) = p_topic
    )
    else false
  end
$$;

-- ------------------------------------------------------------------ Realtime

drop policy if exists "p2call: слушать своё" on realtime.messages;
create policy "p2call: слушать своё" on realtime.messages
  for select to authenticated
  using (extension in ('broadcast', 'presence') and p2call.may_listen((select realtime.topic())));

-- Рассылать напрямую нельзя никому: сообщения отправляют функции, и отправителя подставляют они.
-- Самому можно только отметиться в списке присутствующих на сервере.
drop policy if exists "p2call: отмечаться на сервере" on realtime.messages;
create policy "p2call: отмечаться на сервере" on realtime.messages
  for insert to authenticated
  with check (
    extension = 'presence'
    and (select realtime.topic()) like 'server:%'
    and p2call.may_listen((select realtime.topic()))
  );

create or replace function p2call.tell_server(p_server uuid) returns void
language sql security definer set search_path = '' as $$
  select realtime.send('{}'::jsonb, 'changed', p2call.topic(p_server), true)
$$;

create or replace function p2call.tell_user(p_user uuid, p_event text, p_payload jsonb) returns void
language sql security definer set search_path = '' as $$
  select realtime.send(p_payload, p_event, 'user:' || p_user::text, true)
$$;

-- ------------------------------------------------------------------ люди и устройства

-- Версия схемы. Доступна без входа: по ней приложение проверяет код подключения.
create or replace function public.p2call_version() returns integer
language sql immutable set search_path = '' as $$ select 1 $$;

create or replace function public.me() returns jsonb
language sql stable security definer set search_path = '' as $$
  select jsonb_build_object('id', p.id, 'username', p.username, 'name', p.name)
  from p2call.profiles p where p.id = p2call.me()
$$;

create or replace function public.set_name(p_name text) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('profile', 1, 20, 60);
  update p2call.profiles set name = btrim(p_name) where id = p2call.me();
end $$;

-- Привязывает ключ устройства к аккаунту. Старые устройства сверх десяти забываются.
create or replace function public.register_device(p_key text) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  device uuid;
begin
  perform p2call.spend('devices', 1, 30, 3600);
  insert into p2call.devices as d (user_id, public_key) values (who, p_key)
  on conflict (public_key) do update set seen_at = now() where d.user_id = who
  returning d.id into device;
  if device is null then
    raise exception 'key_taken' using errcode = '42501';
  end if;
  delete from p2call.devices where id in (
    select d.id from p2call.devices d where d.user_id = who and d.id <> device
    order by d.seen_at desc offset 9
  );
  return device;
end $$;

create or replace function public.remove_device(p_device uuid) returns void
language sql security definer set search_path = '' as $$
  delete from p2call.devices where id = p_device and user_id = p2call.me()
$$;

create or replace function public.my_devices() returns jsonb
language sql stable security definer set search_path = '' as $$
  select coalesce(jsonb_agg(jsonb_build_object(
    'id', d.id, 'key', d.public_key,
    'created', (extract(epoch from d.created_at) * 1000)::bigint,
    'seen', (extract(epoch from d.seen_at) * 1000)::bigint
  ) order by d.seen_at desc), '[]'::jsonb)
  from p2call.devices d where d.user_id = p2call.me()
$$;

-- Только точный логин: перебирать и листать людей нельзя.
create or replace function public.find_user(p_login text) returns jsonb
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('find', 1, 30, 60);
  return (
    select jsonb_build_object('id', p.id, 'username', p.username, 'name', p.name)
    from p2call.profiles p where p.username = lower(btrim(p_login))
  );
end $$;

-- Имена и ключи людей, чьи номера уже известны.
create or replace function public.people(p_users uuid[]) returns jsonb
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('people', 1, 600, 60);
  if cardinality(p_users) > 200 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  return (
    select coalesce(jsonb_agg(jsonb_build_object(
      'id', p.id, 'username', p.username, 'name', p.name,
      'devices', (
        select coalesce(jsonb_agg(jsonb_build_object('id', d.id, 'key', d.public_key)), '[]'::jsonb)
        from p2call.devices d where d.user_id = p.id
      )
    )), '[]'::jsonb)
    from p2call.profiles p where p.id = any(p_users)
  );
end $$;

create or replace function public.set_blocked(p_user uuid, p_blocked boolean) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('blocks', 1, 120, 60);
  if p_blocked and (select count(*) from p2call.blocks b where b.user_id = p2call.me()) >= 5000 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  if p_blocked then
    insert into p2call.blocks (user_id, blocked_id) values (p2call.me(), p_user)
    on conflict do nothing;
  else
    delete from p2call.blocks where user_id = p2call.me() and blocked_id = p_user;
  end if;
end $$;

-- Приложение, которое не умеет открыть закрытый список, получит отказ, а не пустой ответ: иначе оно
-- решило бы, что знакомых убрали.
create or replace function p2call.no_notebook() returns void
language plpgsql stable set search_path = '' as $$
begin
  if exists (select 1 from p2call.notebook n where n.user_id = p2call.me()) then
    raise exception 'notebook' using errcode = '55000';
  end if;
end $$;

drop function if exists public.my_contacts();
create function public.my_contacts() returns jsonb
language plpgsql stable security definer set search_path = '' as $$
begin
  perform p2call.no_notebook();
  return (select coalesce(jsonb_agg(jsonb_build_object(
    'id', p.id, 'username', p.username, 'name', p.name,
    'blocked', exists (
      select 1 from p2call.blocks b where b.user_id = c.user_id and b.blocked_id = p.id
    ),
    'at', (extract(epoch from c.added_at) * 1000)::bigint
  ) order by c.added_at), '[]'::jsonb)
  from p2call.contacts c join p2call.profiles p on p.id = c.contact_id
  where c.user_id = p2call.me());
end $$;

-- Закрытый список знакомых. `p_known` — какую версию приложение уже знает: её не повторяем.
create or replace function public.my_notebook(p_known bigint) returns jsonb
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('contacts', 1, 1200, 60);
  return (
    select jsonb_build_object(
      'version', coalesce(n.version, 0),
      'sealed', case when n.version = p_known then null else n.sealed end,
      'age', coalesce(extract(epoch from now() - n.changed_at)::bigint, 0),
      'blocked', (
        select coalesce(jsonb_agg(b.blocked_id), '[]'::jsonb)
        from p2call.blocks b where b.user_id = p2call.me()
      )
    ) from (select 1) one left join p2call.notebook n on n.user_id = p2call.me()
  );
end $$;

-- Записывает список, если его с версии `p_from` никто не менял. Открытый после этого не нужен.
create or replace function public.set_notebook(p_from bigint, p_version bigint, p_sealed text)
returns boolean
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
begin
  perform p2call.spend('notebook', 1, 120, 60);
  if length(p_sealed) > 600000 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  if p_from = 0 then
    insert into p2call.notebook (user_id, version, sealed) values (who, p_version, p_sealed)
    on conflict do nothing;
  else
    update p2call.notebook n set version = p_version, sealed = p_sealed, changed_at = now()
    where n.user_id = who and n.version = p_from and p_version > p_from;
  end if;
  if not found then
    return false;
  end if;
  delete from p2call.contacts c where c.user_id = who;
  perform p2call.tell_user(who, 'contacts', '{}'::jsonb);
  return true;
end $$;

-- Остальные свои устройства узнают о перемене сразу.
create or replace function public.set_contact(p_user uuid, p_on boolean) returns void
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
begin
  perform p2call.no_notebook();
  perform p2call.spend('contacts', 1, 1200, 60);
  if p_on then
    if (select count(*) from p2call.contacts c where c.user_id = who) >= 1000 then
      raise exception 'too_many' using errcode = '54000';
    end if;
    -- Человек мог удалить аккаунт, а помнить его незачем.
    insert into p2call.contacts (user_id, contact_id)
    select who, p.id from p2call.profiles p where p.id = p_user and p.id <> who
    on conflict do nothing;
  else
    delete from p2call.contacts where user_id = who and contact_id = p_user;
  end if;
  if found then
    perform p2call.tell_user(who, 'contacts', '{}'::jsonb);
  end if;
end $$;

create or replace function public.delete_account() returns void
language plpgsql security definer set search_path = '' as $$
begin
  -- По одному: двое знакомых, уходя одновременно, удаляли бы общие записи навстречу друг другу.
  perform pg_advisory_xact_lock(hashtext('p2call.delete_account'));
  delete from auth.users where id = p2call.me();
end $$;

-- ------------------------------------------------------------------ сигналы

-- Сигналы доходят только тем, кто сейчас на связи. Realtime хранит их несколько дней, поэтому
-- кроме числа ограничен и объём: иначе один человек занял бы всю базу.
create or replace function public.signal(p_from uuid, p_to uuid, p_body jsonb) returns boolean
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  target uuid;
begin
  perform p2call.own_device(p_from);
  perform p2call.spend('signal', 1, 1200, 60);
  if p_body is null or pg_column_size(p_body) > 96000 then
    raise exception 'bad_request' using errcode = '22023';
  end if;
  perform p2call.spend('signal_minute', pg_column_size(p_body), 4000000, 60);
  perform p2call.spend('signal_day', pg_column_size(p_body), 40000000, 86400);
  select d.user_id into target from p2call.devices d where d.id = p_to;
  if target is null or exists (
    select 1 from p2call.blocks b where b.user_id = target and b.blocked_id = who
  ) then
    return false;
  end if;
  perform p2call.tell_user(target, 'signal', jsonb_build_object(
    'to', p_to, 'from', who, 'device', p_from, 'body', p_body
  ));
  return true;
end $$;

-- Записывает устройство в помощники и называет до восьми случайных других. Чьи они, не говорит.
create or replace function public.join_relays(p_device uuid, p_key text) returns jsonb
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  mine uuid;
begin
  perform p2call.own_device(p_device);
  perform p2call.spend('relays', 1, 30, 3600);
  if exists (select 1 from p2call.devices d where d.public_key = p_key) then
    raise exception 'bad_request' using errcode = '22023';
  end if;
  delete from p2call.relays r where r.seen_at < now() - interval '1 day';
  insert into p2call.relays as r (device_id, public_key) values (p_device, p_key)
  on conflict (device_id) do update set seen_at = now(), public_key = p_key,
    token = case when r.public_key = p_key then r.token else gen_random_uuid() end
  returning r.token into mine;
  return jsonb_build_object('me', mine, 'others', (
    select coalesce(jsonb_agg(jsonb_build_object('id', o.token, 'key', o.public_key)), '[]'::jsonb)
    from (
      select r.token, r.public_key
      from p2call.relays r join p2call.devices d on d.id = r.device_id
      where d.user_id <> who and r.seen_at > now() - interval '3 hours'
      order by random() limit 8
    ) o
  ));
end $$;

create or replace function public.leave_relays(p_device uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.own_device(p_device);
  delete from p2call.relays r where r.device_id = p_device;
end $$;

-- Сигнал помощнику. Ни имени, ни номера отправителя в нём нет. Ответ всегда один и тот же: по
-- отказу можно было бы понять, кто кого заблокировал.
create or replace function public.signal_relay(p_device uuid, p_to uuid, p_body jsonb) returns boolean
language plpgsql security definer set search_path = '' as $$
declare
  mine p2call.relays;
  target uuid;
begin
  perform p2call.own_device(p_device);
  perform p2call.spend('signal', 1, 1200, 60);
  if p_body is null or pg_column_size(p_body) > 16000 then
    raise exception 'bad_request' using errcode = '22023';
  end if;
  perform p2call.spend('signal_minute', pg_column_size(p_body), 4000000, 60);
  perform p2call.spend('signal_day', pg_column_size(p_body), 40000000, 86400);
  select * into mine from p2call.relays r where r.device_id = p_device;
  if mine.token is null then
    raise exception 'bad_request' using errcode = '22023';
  end if;
  select d.user_id into target
  from p2call.relays r join p2call.devices d on d.id = r.device_id where r.token = p_to;
  if target is not null then
    perform p2call.tell_user(target, 'relay', jsonb_build_object(
      'to', p_to, 'from', mine.token, 'key', mine.public_key, 'body', p_body
    ));
  end if;
  return true;
end $$;

create or replace function public.ice_servers() returns jsonb
language sql stable security definer set search_path = '' as $$
  select coalesce(
    (select s.value from p2call.settings s where s.key = 'ice' and p2call.me() is not null),
    '[]'::jsonb
  )
$$;

-- ------------------------------------------------------------------ серверы

create or replace function public.my_servers() returns jsonb
language sql stable security definer set search_path = '' as $$
  select coalesce(jsonb_agg(jsonb_build_object(
    'id', s.id, 'name', s.name, 'owner', s.owner_id, 'invite', s.invite, 'face', s.face,
    'room', s.room, 'epoch', s.epoch,
    'passes', (
      select coalesce(jsonb_object_agg(k.device_id, k.pass), '{}'::jsonb)
      from p2call.passes k join p2call.devices d on d.id = k.device_id
      join p2call.members m on m.server_id = k.server_id and m.user_id = d.user_id
      where k.server_id = s.id
    ),
    'channels', (
      select coalesce(jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name, 'kind', c.kind)
        order by c.kind, c.created_at), '[]'::jsonb)
      from p2call.channels c where c.server_id = s.id
    ),
    'members', (
      select coalesce(jsonb_agg(jsonb_build_object('id', p.id, 'username', p.username, 'name', p.name)
        order by lower(p.name), p.id), '[]'::jsonb)
      from p2call.members m join p2call.profiles p on p.id = m.user_id where m.server_id = s.id
    )
  ) order by mine.joined_at), '[]'::jsonb)
  from p2call.members mine join p2call.servers s on s.id = mine.server_id
  where mine.user_id = p2call.me()
$$;

-- Номера сервера и каналов придумывает приложение: названия закрыты вместе с ними. `p_channels` —
-- список `{id, name, kind}`. Версии до 0.11.0 присылают только открытое название.
drop function if exists public.create_server(text);
create or replace function public.create_server(
  p_name text, p_server uuid default null, p_channels jsonb default null
) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  server uuid;
begin
  perform p2call.spend('servers', 1, 10, 3600);
  if (select count(*) from p2call.servers s where s.owner_id = who) >= 50 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  insert into p2call.servers (id, name, owner_id, epoch)
  values (coalesce(p_server, gen_random_uuid()), btrim(p_name), who, (p_server is not null)::int)
  returning id into server;
  insert into p2call.members (server_id, user_id) values (server, who);
  if p_channels is null then
    insert into p2call.channels (server_id, name, kind)
    values (server, 'общий', 'text'), (server, 'Голосовой', 'voice');
  else
    insert into p2call.channels (id, server_id, name, kind)
    select c.id, server, c.name, c.kind
    from jsonb_to_recordset(p_channels) as c(id uuid, name text, kind text) limit 10;
  end if;
  -- Остальные свои устройства ещё не слушают этот сервер и сами о нём не узнают.
  perform p2call.tell_user(who, 'servers', '{}'::jsonb);
  return server;
end $$;

create or replace function public.join_server(p_invite text) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  server uuid;
begin
  perform p2call.spend('join', 1, 20, 60);
  select s.id into server from p2call.servers s where s.invite = lower(btrim(p_invite));
  if server is null then
    raise exception 'bad_invite' using errcode = 'P0002';
  end if;
  if (select count(*) from p2call.members m where m.server_id = server) >= 100 then
    raise exception 'server_full' using errcode = '54000';
  end if;
  insert into p2call.members (server_id, user_id) values (server, who) on conflict do nothing;
  perform p2call.tell_user(who, 'servers', '{}'::jsonb);
  perform p2call.tell_server(server);
  return server;
end $$;

-- Ушедшему пропуск и ключи больше не нужны.
create or replace function p2call.drop_keys(p_server uuid, p_user uuid) returns void
language sql security definer set search_path = '' as $$
  delete from p2call.passes where server_id = p_server
    and device_id in (select d.id from p2call.devices d where d.user_id = p_user);
  delete from p2call.grants where server_id = p_server
    and device_id in (select d.id from p2call.devices d where d.user_id = p_user);
$$;

-- Владелец уйти не может: сервер остался бы ничьим. Он может его удалить.
create or replace function public.leave_server(p_server uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('join', 1, 20, 60);
  delete from p2call.members m where m.server_id = p_server and m.user_id = p2call.me()
    and not exists (
      select 1 from p2call.servers s where s.id = p_server and s.owner_id = m.user_id
    );
  if not found then
    raise exception 'owner_stays' using errcode = '42501';
  end if;
  perform p2call.drop_keys(p_server, p2call.me());
  perform p2call.tell_server(p_server);
end $$;

create or replace function public.delete_server(p_server uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  perform p2call.tell_user(m.user_id, 'servers', '{}'::jsonb)
  from p2call.members m where m.server_id = p_server;
  delete from p2call.servers where id = p_server;
end $$;

-- Меняет ключ сервера: после исключения участника или когда ключа ещё не было. Названия приходят
-- закрытыми заново, а новый ключ — запечатанным для каждого устройства.
create or replace function public.rekey_server(
  p_server uuid, p_device uuid, p_epoch integer, p_name text, p_channels jsonb, p_grants jsonb
) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  perform p2call.own_device(p_device);
  if jsonb_array_length(p_grants) > 1000 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  -- Два своих устройства могли взяться за это разом: ключ сменит первое.
  update p2call.servers set epoch = p_epoch, name = p_name
  where id = p_server and epoch = p_epoch - 1;
  if not found then
    raise exception 'stale';
  end if;
  update p2call.channels c set name = fresh.value
  from jsonb_each_text(p_channels) as fresh
  where c.server_id = p_server and c.id = fresh.key::uuid;
  delete from p2call.passes where server_id = p_server;
  delete from p2call.grants where server_id = p_server and epoch < p_epoch - 50;
  -- Ключ получают только устройства участников.
  insert into p2call.grants (server_id, device_id, epoch, from_device, box)
  select p_server, d.id, p_epoch, p_device, g.box
  from jsonb_to_recordset(p_grants) as g(device uuid, box text)
  join p2call.devices d on d.id = g.device
  join p2call.members m on m.server_id = p_server and m.user_id = d.user_id
  on conflict (server_id, device_id, epoch) do nothing;
  perform p2call.tell_server(p_server);
end $$;

-- Отдаёт ключ сервера ещё одному своему устройству.
create or replace function public.grant_server(
  p_server uuid, p_from uuid, p_to uuid, p_epoch integer, p_box text
) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('grant', 1, 300, 60);
  perform p2call.own_device(p_from);
  perform p2call.own_device(p_to);
  insert into p2call.grants as g (server_id, device_id, epoch, from_device, box)
  select p_server, p_to, p_epoch, p_from, p_box
  from p2call.servers s where s.id = p_server and s.epoch = p_epoch
    and p2call.is_member(p_server, p2call.me())
  on conflict (server_id, device_id, epoch) do update
    set from_device = excluded.from_device, box = excluded.box;
  if found then
    perform p2call.tell_user(p2call.me(), 'servers', '{}'::jsonb);
  end if;
end $$;

-- Ключи серверов, которые ждут это устройство.
create or replace function public.my_grants(p_device uuid) returns jsonb
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('grant', 1, 300, 60);
  perform p2call.own_device(p_device);
  return (
    select coalesce(jsonb_agg(jsonb_build_object(
      'server', g.server_id, 'epoch', g.epoch, 'box', g.box,
      'device', g.from_device, 'user', d.user_id
    ) order by g.epoch), '[]'::jsonb)
    from p2call.grants g join p2call.devices d on d.id = g.from_device
    where g.device_id = p_device and p2call.is_member(g.server_id, p2call.me())
  );
end $$;

-- Показывает остальным участникам пропуск этого устройства. Ключ ему больше не нужен.
create or replace function public.show_pass(
  p_server uuid, p_device uuid, p_epoch integer, p_pass text
) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('grant', 1, 300, 60);
  perform p2call.own_device(p_device);
  insert into p2call.passes as k (server_id, device_id, pass)
  select p_server, p_device, p_pass
  from p2call.servers s where s.id = p_server and s.epoch = p_epoch
    and p2call.is_member(p_server, p2call.me())
  on conflict (server_id, device_id) do update set pass = excluded.pass;
  if found then
    delete from p2call.grants
    where server_id = p_server and device_id = p_device and epoch <= p_epoch;
    perform p2call.tell_server(p_server);
  end if;
end $$;

create or replace function public.rename_server(p_server uuid, p_name text) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  update p2call.servers set name = btrim(p_name) where id = p_server;
  perform p2call.tell_server(p_server);
end $$;

create or replace function public.set_server_face(p_server uuid, p_face text) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  update p2call.servers set face = p_face where id = p_server;
  perform p2call.tell_server(p_server);
end $$;

-- Прежнее приглашение перестаёт действовать.
create or replace function public.renew_invite(p_server uuid) returns text
language plpgsql security definer set search_path = '' as $$
declare
  fresh text := encode(extensions.gen_random_bytes(10), 'hex');
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  update p2call.servers set invite = fresh where id = p_server;
  perform p2call.tell_server(p_server);
  return fresh;
end $$;

create or replace function public.kick_member(p_server uuid, p_user uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  if p_user = p2call.me() then
    raise exception 'owner_stays' using errcode = '42501';
  end if;
  delete from p2call.members where server_id = p_server and user_id = p_user;
  perform p2call.drop_keys(p_server, p_user);
  perform p2call.tell_user(p_user, 'servers', '{}'::jsonb);
  -- Участники услышат об этом на прежнем канале и перейдут на новый: он виден только им.
  perform p2call.tell_server(p_server);
  -- С прежним приглашением исключённый вернулся бы сразу.
  update p2call.servers set
    invite = encode(extensions.gen_random_bytes(10), 'hex'), room = gen_random_uuid()
  where id = p_server;
end $$;

drop function if exists public.create_channel(uuid, text, text);
create or replace function public.create_channel(
  p_server uuid, p_name text, p_kind text, p_channel uuid default null
) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  channel uuid;
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  if (select count(*) from p2call.channels c where c.server_id = p_server) >= 100 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  insert into p2call.channels (id, server_id, name, kind)
  values (coalesce(p_channel, gen_random_uuid()), p_server, btrim(p_name), p_kind)
  returning id into channel;
  perform p2call.tell_server(p_server);
  return channel;
end $$;

create or replace function public.rename_channel(p_channel uuid, p_name text) returns void
language plpgsql security definer set search_path = '' as $$
declare
  server uuid;
begin
  perform p2call.spend('manage', 1, 120, 60);
  select c.server_id into server from p2call.channels c where c.id = p_channel;
  perform p2call.own_server(server);
  update p2call.channels set name = btrim(p_name) where id = p_channel;
  perform p2call.tell_server(server);
end $$;

create or replace function public.delete_channel(p_channel uuid) returns void
language plpgsql security definer set search_path = '' as $$
declare
  server uuid;
begin
  perform p2call.spend('manage', 1, 120, 60);
  select c.server_id into server from p2call.channels c where c.id = p_channel;
  perform p2call.own_server(server);
  delete from p2call.channels where id = p_channel;
  perform p2call.tell_server(server);
end $$;

-- ------------------------------------------------------------------ права

-- Supabase сам раздаёт права на новые функции всем подряд, поэтому сначала отбираем их у всех.
do $$
declare
  name text;
  signature regprocedure;
begin
  for signature in
    select p.oid::regprocedure from pg_proc p where p.pronamespace = 'p2call'::regnamespace
  loop
    execute format('revoke all on function %s from public, anon, authenticated', signature);
  end loop;
  foreach name in array array[
    'me', 'set_name', 'register_device', 'remove_device', 'my_devices', 'find_user', 'people',
    'set_blocked', 'my_contacts', 'set_contact', 'my_notebook', 'set_notebook', 'delete_account', 'signal',
    'join_relays', 'leave_relays', 'signal_relay', 'ice_servers', 'my_servers', 'create_server', 'join_server', 'leave_server', 'delete_server',
    'rename_server', 'set_server_face', 'renew_invite', 'kick_member', 'create_channel', 'rename_channel',
    'delete_channel', 'rekey_server', 'grant_server', 'my_grants', 'show_pass'
  ] loop
    select p.oid::regprocedure into strict signature from pg_proc p
    where p.pronamespace = 'public'::regnamespace and p.proname = name;
    execute format('revoke all on function %s from public, anon', signature);
    execute format('grant execute on function %s to authenticated', signature);
  end loop;
end $$;

revoke all on function public.p2call_version() from public;
grant execute on function public.p2call_version() to anon, authenticated;

-- Политикам Realtime нужна одна проверка из закрытой схемы — и только она.
grant usage on schema p2call to authenticated;
grant execute on function p2call.may_listen(text) to authenticated;

notify pgrst, 'reload schema';
