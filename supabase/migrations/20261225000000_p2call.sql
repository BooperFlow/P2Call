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
alter table p2call.blocks enable row level security;
alter table p2call.contacts enable row level security;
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

create or replace function public.my_contacts() returns jsonb
language sql stable security definer set search_path = '' as $$
  select coalesce(jsonb_agg(jsonb_build_object(
    'id', p.id, 'username', p.username, 'name', p.name,
    'blocked', exists (
      select 1 from p2call.blocks b where b.user_id = c.user_id and b.blocked_id = p.id
    ),
    'at', (extract(epoch from c.added_at) * 1000)::bigint
  ) order by c.added_at), '[]'::jsonb)
  from p2call.contacts c join p2call.profiles p on p.id = c.contact_id
  where c.user_id = p2call.me()
$$;

-- Остальные свои устройства узнают о перемене сразу.
create or replace function public.set_contact(p_user uuid, p_on boolean) returns void
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
begin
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
    'room', s.room,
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

create or replace function public.create_server(p_name text) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  who uuid := p2call.me();
  server uuid;
begin
  perform p2call.spend('servers', 1, 10, 3600);
  if (select count(*) from p2call.servers s where s.owner_id = who) >= 50 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  insert into p2call.servers (name, owner_id) values (btrim(p_name), who) returning id into server;
  insert into p2call.members (server_id, user_id) values (server, who);
  insert into p2call.channels (server_id, name, kind)
  values (server, 'общий', 'text'), (server, 'Голосовой', 'voice');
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
  perform p2call.tell_user(p_user, 'servers', '{}'::jsonb);
  -- Участники услышат об этом на прежнем канале и перейдут на новый: он виден только им.
  perform p2call.tell_server(p_server);
  -- С прежним приглашением исключённый вернулся бы сразу.
  update p2call.servers set
    invite = encode(extensions.gen_random_bytes(10), 'hex'), room = gen_random_uuid()
  where id = p_server;
end $$;

create or replace function public.create_channel(p_server uuid, p_name text, p_kind text) returns uuid
language plpgsql security definer set search_path = '' as $$
declare
  channel uuid;
begin
  perform p2call.spend('manage', 1, 120, 60);
  perform p2call.own_server(p_server);
  if (select count(*) from p2call.channels c where c.server_id = p_server) >= 100 then
    raise exception 'too_many' using errcode = '54000';
  end if;
  insert into p2call.channels (server_id, name, kind) values (p_server, btrim(p_name), p_kind)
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
    'set_blocked', 'my_contacts', 'set_contact', 'delete_account', 'signal',
    'ice_servers', 'my_servers', 'create_server', 'join_server', 'leave_server', 'delete_server',
    'rename_server', 'set_server_face', 'renew_invite', 'kick_member', 'create_channel', 'rename_channel',
    'delete_channel'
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
