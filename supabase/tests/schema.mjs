// Проверяет схему во встроенном Postgres: права, подмену отправителя, пределы.
// Запуск: npm ci --ignore-scripts && node schema.mjs
import { PGlite } from '@electric-sql/pglite';
import { pgcrypto } from '@electric-sql/pglite/contrib/pgcrypto';
import { readFileSync, readdirSync } from 'node:fs';
const dir = new URL('../migrations/', import.meta.url).pathname;
const sql = readdirSync(dir)
  .sort()
  .map((f) => readFileSync(dir + f, 'utf8'))
  .join('\n');
const db = new PGlite({ extensions: { pgcrypto } });
await db.exec(`
create role anon nologin; create role authenticated nologin; create role service_role nologin bypassrls;
create schema extensions; create schema auth; create schema realtime;
grant usage on schema public, realtime, auth to anon, authenticated;
alter default privileges in schema public grant all on functions to anon, authenticated;
alter default privileges in schema public grant all on tables to anon, authenticated;
create table auth.users(id uuid primary key default gen_random_uuid(), email text);
create function auth.uid() returns uuid language sql stable as $$ select nullif(current_setting('request.uid',true),'')::uuid $$;
create table realtime.messages(id bigserial, topic text, extension text, payload jsonb, event text, private boolean);
alter table realtime.messages enable row level security;
grant select,insert on realtime.messages to authenticated, anon; grant usage on all sequences in schema realtime to authenticated;
create function realtime.topic() returns text language sql stable as $$ select current_setting('realtime.topic',true) $$;
create function realtime.send(p jsonb, e text, t text, pr boolean default true) returns void language sql security definer as $$ insert into realtime.messages(topic,extension,payload,event,private) values(t,'broadcast',p,e,pr) $$;
`);
await db.exec(sql);
await db.exec(sql);
let ok = 0,
  bad = 0;
const check = (name, v) => {
  v ? ok++ : (bad++, console.log('ПРОВАЛ', name));
};
const as = async (uid, q, args = [], role = 'authenticated') => {
  await db.exec(`begin; set local role ${role}; select set_config('request.uid','${uid ?? ''}',true);`);
  try {
    const r = await db.query(q, args);
    await db.exec('commit');
    return r.rows;
  } catch (e) {
    await db.exec('rollback');
    throw e;
  }
};
const fails = async (name, p, text) => {
  try {
    await p();
    check(name, false);
  } catch (e) {
    check(name + ' → ' + e.message, !text || e.message.includes(text));
  }
};
const one = async (uid, q, args) => Object.values((await as(uid, q, args))[0])[0];
const user = async (n) =>
  (await db.query(`insert into auth.users(email) values($1) returning id`, [n + '@p2call.invalid'])).rows[0]
    .id;
await fails(
  'настоящая почта',
  () => db.query(`insert into auth.users(email) values('someone@example.com')`),
  'only logins',
);
const [a, b, c] = [await user('alice'), await user('bob'), await user('carol')];
await fails(
  'смена логина',
  () => db.query(`update auth.users set email='eve@p2call.invalid' where id=$1`, [a]),
  'cannot be changed',
);
check('me', (await one(a, 'select me()')).username === 'alice');
await fails('me без входа', () => as(null, 'select me()'), 'unauthorized');
const key = (i) => Buffer.alloc(32, i).toString('base64');
const da = await one(a, 'select register_device($1)', [key(1)]),
  db1 = await one(b, 'select register_device($1)', [key(2)]),
  dc = await one(c, 'select register_device($1)', [key(3)]);
check('повтор даёт тот же номер', da === (await one(a, 'select register_device($1)', [key(1)])));
await fails('чужой ключ', () => as(b, 'select register_device($1)', [key(1)]), 'key_taken');
await fails('кривой ключ', () => as(b, `select register_device('xx')`));
check('find', (await one(a, `select find_user('BOB ')`)).id === b);
check('find нет', (await one(a, `select find_user('nobody')`)) === null);
const people = await one(a, 'select people($1)', [[a, b]]);
check('people', people.length === 2 && people.find((p) => p.id === b).devices[0].key === key(2));
// сигналы
await fails(
  'сигнал от чужого устройства',
  () => one(a, 'select signal($1,$2,$3)', [db1, dc, '{}']),
  'unknown_device',
);
check('signal', (await one(a, 'select signal($1,$2,$3)', [da, db1, '{"t":"offer"}'])) === true);
await fails(
  'signal велик',
  () =>
    one(a, 'select signal($1,$2,$3)', [
      da,
      db1,
      JSON.stringify({ x: Array.from({ length: 20000 }, () => Math.random()) }),
    ]),
  'bad_request',
);
const ev = (await db.query(`select * from realtime.messages order by id desc limit 1`)).rows[0];
check(
  'signal event',
  ev.topic === 'user:' + b &&
    ev.payload.from === a &&
    ev.payload.device === da &&
    ev.event === 'signal' &&
    ev.private,
);
await as(b, 'select set_blocked($1,true)', [a]);
check('блок: сигнал', (await one(a, 'select signal($1,$2,$3)', [da, db1, '{}'])) === false);
await as(b, 'select set_blocked($1,false)', [a]);
// знакомые
const contacts = async (who) => (await one(who, 'select my_contacts()')).map((x) => x.username);
for (let i = 0; i < 2; i++) await as(a, 'select set_contact($1,true)', [b]);
await as(a, 'select set_contact($1,true)', [a]);
await as(a, 'select set_contact($1,true)', ['00000000-0000-4000-8000-000000000000']);
check('знакомые свои', (await contacts(a)).join() === 'bob' && (await contacts(b)).length === 0);
const told = `select count(*)::int n from realtime.messages where event='contacts' and topic=$1`;
check('о знакомом сказано один раз', (await db.query(told, ['user:' + a])).rows[0].n === 1);
check('другим не сказано', (await db.query(told, ['user:' + b])).rows[0].n === 0);
await as(a, 'select set_blocked($1,true)', [b]);
check('знакомый заблокирован', (await one(a, 'select my_contacts()'))[0].blocked === true);
await as(a, 'select set_blocked($1,false)', [b]);
await as(a, 'select set_contact($1,false)', [b]);
check('знакомый убран', (await contacts(a)).length === 0);
await as(a, 'select set_contact($1,true)', [b]);
// закрытый список знакомых
const book = (who, known) => one(who, 'select my_notebook($1)', [known]);
const write = (who, from, version, text) => one(who, 'select set_notebook($1,$2,$3)', [from, version, text]);
check('списка ещё нет', JSON.stringify(await book(a, 0)) === JSON.stringify({ age: 0, sealed: null, blocked: [], version: 0 }), JSON.stringify(await book(a, 0)));
check('список записан', (await write(a, 0, 1, 'YWJj')) === true && (await write(a, 0, 1, 'eHl6')) === false);
check('открытый список пуст', (await db.query('select count(*)::int n from p2call.contacts where user_id=$1', [a])).rows[0].n === 0);
check('список читается', (await book(a, 0)).sealed === 'YWJj' && (await book(a, 1)).sealed === null && (await book(b, 0)).version === 0);
check('версии по порядку', (await write(a, 5, 6, 'YWJj')) === false && (await write(a, 1, 1, 'YWJj')) === false && (await write(a, 1, 2, 'eHl6')) === true);
await as(a, 'select set_blocked($1,true)', [b]);
check('заблокированные рядом со списком', (await book(a, 2)).blocked.join() === b);
await as(a, 'select set_blocked($1,false)', [b]);
await fails('старое приложение не увидит пустоту', () => contacts(a), 'notebook');
await fails('и не запишет открыто', () => as(a, 'select set_contact($1,true)', [b]), 'notebook');
await fails('список не текст', () => write(a, 2, 3, 'друзья'), 'check');
// серверы
const s = await one(a, `select create_server(' Дом ')`);
let my = await one(a, 'select my_servers()');
check(
  'мой сервер',
  my.length === 1 && my[0].name === 'Дом' && my[0].channels.length === 2 && my[0].channels[0].kind === 'text',
);
check('чужому не видно', (await one(b, 'select my_servers()')).length === 0);
const heard = `select count(*)::int n from realtime.messages where event='servers' and topic=$1`;
check('о сервере знают свои устройства', (await db.query(heard, ['user:' + a])).rows[0].n === 1);
await fails('кривое приглашение', () => as(b, `select join_server('zzz')`), 'bad_invite');
const inv = my[0].invite;
check('вход', (await one(b, 'select join_server($1)', [inv])) === s);
const [txt] = my[0].channels.map((x) => x.id);
for (const [n, q, args] of [
  ['rename', 'select rename_server($1,$2)', [s, 'x']],
  ['face', 'select set_server_face($1,$2)', [s, 'a'.repeat(64)]],
  ['invite', 'select renew_invite($1)', [s]],
  ['kick', 'select kick_member($1,$2)', [s, a]],
  ['channel', 'select create_channel($1,$2,$3)', [s, 'x', 'text']],
  ['delch', 'select delete_channel($1)', [txt]],
  ['rench', 'select rename_channel($1,$2)', [txt, 'x']],
  ['del', 'select delete_server($1)', [s]],
])
  await fails('не владелец: ' + n, () => as(b, q, args), 'owner_only');
const mark = '0af9'.repeat(16);
check('картинки сначала нет', (await one(b, 'select my_servers()'))[0].face === null);
await as(a, 'select set_server_face($1,$2)', [s, mark]);
check('отпечаток видят участники', (await one(b, 'select my_servers()'))[0].face === mark);
await fails('отпечаток картинки, а не она сама', () => as(a, 'select set_server_face($1,$2)', [s, 'a'.repeat(500)]), 'servers_face_check');
await fails('картинка без входа', () => as(null, 'select set_server_face($1,$2)', [s, mark], 'anon'), 'permission denied');
await as(a, 'select set_server_face($1,null)', [s]);
check('картинку убрали', (await one(b, 'select my_servers()'))[0].face === null);
await fails('владелец не уходит', () => as(a, 'select leave_server($1)', [s]), 'owner_stays');
await fails('себя не выгнать', () => as(a, 'select kick_member($1,$2)', [s, a]), 'owner_stays');
const ch = await one(a, 'select create_channel($1,$2,$3)', [s, 'игры', 'voice']);
await as(a, 'select rename_channel($1,$2)', [ch, '  кино  ']);
check(
  'канал переименован',
  (await db.query('select name from p2call.channels where id = $1', [ch])).rows[0].name === 'кино',
);
await fails('пустое имя канала', () => as(a, 'select rename_channel($1,$2)', [ch, '  ']), 'channels_name_check');
await fails('канал без входа', () => as(null, 'select rename_channel($1,$2)', [ch, 'x'], 'anon'), 'permission denied');
await as(a, 'select delete_channel($1)', [ch]);
await fails(
  'удалить чужой/несуществующий',
  () => as(a, 'select delete_channel($1)', ['00000000-0000-4000-8000-000000000000']),
  'owner_only',
);
// realtime
const listen = async (uid, topic) => {
  await db.exec(
    `begin; set local role authenticated; select set_config('request.uid','${uid}',true); select set_config('realtime.topic','${topic}',true);`,
  );
  const r = (await db.query('select count(*)::int n from realtime.messages')).rows[0].n;
  await db.exec('rollback');
  return r > 0;
};
check('слушать своё', await listen(a, 'user:' + a));
check('слушать чужое', !(await listen(a, 'user:' + b)));
check('сервер участнику', await listen(b, 'server:' + s));
check('сервер чужому', !(await listen(c, 'server:' + s)));
check('прочее', !(await listen(a, 'anything')));
const track = async (uid, topic, ext) => {
  await db.exec(
    `begin; set local role authenticated; select set_config('request.uid','${uid}',true); select set_config('realtime.topic','${topic}',true);`,
  );
  try {
    await db.query(`insert into realtime.messages(topic,extension) values($1,$2)`, [topic, ext]);
    await db.exec('rollback');
    return true;
  } catch {
    await db.exec('rollback');
    return false;
  }
};
check('отметиться', await track(b, 'server:' + s, 'presence'));
check('рассылать самому нельзя', !(await track(b, 'server:' + s, 'broadcast')));
check(
  'в чужой личный нельзя',
  !(await track(b, 'user:' + a, 'broadcast')) && !(await track(b, 'user:' + a, 'presence')),
);
check('чужому отметиться нельзя', !(await track(c, 'server:' + s, 'presence')));
// права
await as(a, 'select kick_member($1,$2)', [s, b]);
check('выгнан', (await one(b, 'select my_servers()')).length === 0);
const room = (await one(a, 'select my_servers()'))[0].room;
check('после исключения канал новый', Boolean(room) && (await listen(a, `server:${s}:${room}`)));
check('на прежнем канале больше никого', !(await listen(a, 'server:' + s)));
check('исключённому новый канал закрыт', !(await listen(b, `server:${s}:${room}`)));
check('и отметиться там нельзя', !(await track(b, `server:${s}:${room}`, 'presence')));
const news = `select topic from realtime.messages where event='changed' order by id desc limit 1`;
check('о перемене сказали на прежнем', (await db.query(news)).rows[0].topic === 'server:' + s);
await as(a, 'select rename_server($1,$2)', [s, 'Дом']);
check('дальше говорят на новом', (await db.query(news)).rows[0].topic === `server:${s}:${room}`);
await fails('старое приглашение', () => as(b, 'select join_server($1)', [inv]), 'bad_invite');
// ключи серверов: база хранит только закрытое
{
  const id = '11111111-2222-4333-8444-555555555555';
  const room = '11111111-2222-4333-8444-666666666666';
  const sealed = 'p2c1.' + 'A'.repeat(200) + '==';
  const pass = (n) => Buffer.alloc(16, n).toString('base64');
  const list = JSON.stringify([{ id: room, name: sealed, kind: 'text' }]);
  check('закрытый сервер', (await one(a, 'select create_server($1,$2,$3)', [sealed, id, list])) === id);
  const mine = async (who) => (await one(who, 'select my_servers()')).find((x) => x.id === id);
  check('названия закрыты', (await mine(a)).name === sealed && (await mine(a)).channels[0].id === room);
  check('ключ первый', (await mine(a)).epoch === 1 && Object.keys((await mine(a)).passes).length === 0);
  await fails('длинное открытое название', () => as(a, 'select rename_server($1,$2)', [id, 'x'.repeat(61)]), 'servers_name_check');
  await fails('слишком длинное закрытое', () => as(a, 'select rename_server($1,$2)', [id, 'p2c1.' + 'A'.repeat(600)]), 'servers_name_check');
  await as(b, 'select join_server($1)', [(await mine(a)).invite]);
  await as(b, 'select show_pass($1,$2,1,$3)', [id, db1, pass(1)]);
  check('пропуск видят участники', (await mine(a)).passes[db1] === pass(1));
  await fails('пропуск за чужое устройство', () => as(b, 'select show_pass($1,$2,1,$3)', [id, da, pass(1)]), 'unknown_device');
  await fails('кривой пропуск', () => as(b, 'select show_pass($1,$2,1,$3)', [id, db1, 'x']), 'passes_pass_check');
  await as(c, 'select show_pass($1,$2,1,$3)', [id, dc, pass(3)]);
  check('пропуск чужого не принят', !(await mine(a)).passes[dc]);
  const names = JSON.stringify({ [room]: sealed });
  const grants = JSON.stringify([{ device: db1, box: 'ключ для b' }, { device: dc, box: 'ключ для c' }]);
  const rekey = (who, device, epoch) => as(who, 'select rekey_server($1,$2,$3,$4,$5,$6)', [id, device, epoch, sealed, names, grants]);
  await fails('ключ меняет только владелец', () => rekey(b, db1, 2), 'owner_only');
  await rekey(a, da, 2);
  await fails('второй раз тот же номер', () => rekey(a, da, 2), 'stale');
  check('прежние пропуска не годятся', (await mine(a)).epoch === 2 && !(await mine(a)).passes[db1]);
  const waits = await one(b, 'select my_grants($1)', [db1]);
  check('ключ ждёт участника', waits.length === 1 && waits[0].box === 'ключ для b' && waits[0].user === a && waits[0].device === da);
  check('чужому ключ не положили', (await one(c, 'select my_grants($1)', [dc])).length === 0);
  await fails('чужие ключи не отдают', () => as(c, 'select my_grants($1)', [db1]), 'unknown_device');
  await fails('ключ чужому устройству', () => as(b, 'select grant_server($1,$2,$3,2,$4)', [id, db1, dc, 'x']), 'unknown_device');
  await as(b, 'select show_pass($1,$2,1,$3)', [id, db1, pass(1)]);
  check('пропуск со старым ключом не принят', !(await mine(a)).passes[db1]);
  await as(b, 'select show_pass($1,$2,2,$3)', [id, db1, pass(2)]);
  check('ключ больше не нужен', (await one(b, 'select my_grants($1)', [db1])).length === 0);
  const db2 = await one(b, 'select register_device($1)', [key(200)]);
  await as(b, 'select grant_server($1,$2,$3,2,$4)', [id, db1, db2, 'своему']);
  check('ключ своему устройству', (await one(b, 'select my_grants($1)', [db2]))[0].box === 'своему');
  await as(a, 'select kick_member($1,$2)', [id, b]);
  check('у исключённого всё забрали', (await db.query('select (select count(*) from p2call.passes)::int + (select count(*) from p2call.grants)::int n')).rows[0].n === 0);
  for (const q of ['my_grants($1::uuid)', 'show_pass($1::uuid,$1::uuid,1,$1::text)', 'grant_server($1::uuid,$1::uuid,$1::uuid,1,$1::text)'])
    await fails('anon ' + q, () => as(null, 'select ' + q, [id], 'anon'), 'permission denied');
  await as(a, 'select delete_server($1)', [id]);
  await as(b, 'select remove_device($1)', [db2]);
}
for (const t of [
  'profiles',
  'devices',
  'members',
  'servers',
  'channels',
  'passes',
  'grants',
  'blocks',
  'contacts',
  'notebook',
  'spending',
  'settings',
])
  for (const r of ['authenticated', 'anon'])
    await fails(
      `таблица ${t} для ${r}`,
      () => as(a, `select * from p2call.${t}`, [], r),
      'permission denied',
    );
await fails(
  'внутренняя функция',
  () => as(a, `select p2call.tell_user($1,'mail','{}')`, [b]),
  'permission denied',
);
await fails('внутренняя функция spend', () => as(a, `select p2call.spend('x',0,1,1)`), 'permission denied');
for (const q of ['select me()', 'select my_servers()', 'select my_contacts()', 'select my_notebook(0)', `select set_notebook(0,1,'YQ')`, `select find_user('bob')`, 'select ice_servers()'])
  await fails('anon ' + q, () => as(null, q, [], 'anon'), 'permission denied');
check('version anon', (await as(null, 'select p2call_version() v', [], 'anon'))[0].v === 1);
const open = (
  await db.query(
    `select p.proname from pg_proc p join pg_namespace n on n.oid=p.pronamespace where n.nspname='public' and has_function_privilege('anon',p.oid,'execute')`,
  )
).rows
  .map((r) => r.proname)
  .filter((n) => n !== 'p2call_version');
check('открытое anon: ' + open, open.length === 0);
await db.query(`insert into p2call.settings values('ice','[{"host":"x:1"}]')`);
check('ice', (await one(a, 'select ice_servers()'))[0].host === 'x:1');
const busy = async (who, times, q, args = []) => {
  for (let i = 0; i < times; i++) {
    try {
      await as(who, q, args);
    } catch (e) {
      return e.message.includes('too_fast');
    }
  }
  return false;
};
// Помощники знакомятся под одноразовыми именами.
{
  const [ra, rb] = [await one(a, 'select join_relays($1,$2)', [da, key(101)]), await one(b, 'select join_relays($1,$2)', [db1, key(102)])];
  check('помощник: первый никого не видит', ra.others.length === 0);
  check('помощник: второй видит первого', rb.others.length === 1 && rb.others[0].id === ra.me && rb.others[0].key === key(101));
  check('помощник: чей он, не сказано', ![a, b, da, db1, 'alice'].some((secret) => JSON.stringify(rb).includes(secret)));
  check('помощник: имя то же, пока тот же ключ', (await one(a, 'select join_relays($1,$2)', [da, key(101)])).me === ra.me);
  check('помощник: сигнал', (await one(b, 'select signal_relay($1,$2,$3)', [db1, ra.me, '{"x":1}'])) === true);
  const told = (await db.query(`select * from realtime.messages where event='relay' order by id desc limit 1`)).rows[0];
  check('помощник: сигнал дошёл', told.topic === 'user:' + a && told.payload.from === rb.me && told.payload.key === key(102));
  check('помощник: отправитель не назван', ![b, db1, 'bob', key(2)].some((secret) => JSON.stringify(told.payload).includes(secret)));
  await fails('помощник: чужое устройство', () => as(b, 'select join_relays($1,$2)', [da, key(103)]));
  await fails('помощник: чужим именем', () => as(b, 'select signal_relay($1,$2,$3)', [da, ra.me, '{}']));
  await fails('помощник: настоящий ключ', () => as(b, 'select join_relays($1,$2)', [db1, key(2)]), 'bad_request');
  await fails('помощник: не записан', () => as(c, 'select signal_relay($1,$2,$3)', [dc, ra.me, '{}']), 'bad_request');
  check('помощник: никого нет', (await one(b, 'select signal_relay($1,$2,$3)', [db1, dc, '{}'])) === true);
  check('помощник: новый ключ — новое имя', (await one(a, 'select join_relays($1,$2)', [da, key(104)])).me !== ra.me);
  await as(a, 'select leave_relays($1)', [da]);
  check('помощник: ушёл', (await one(b, 'select join_relays($1,$2)', [db1, key(102)])).others.length === 0);
}
const heavy = JSON.stringify({ x: Buffer.from(Array.from({ length: 60000 }, () => Math.random() * 256)).toString('base64') });
check('объём сигналов ограничен', await busy(c, 200, 'select signal($1,$2,$3)', [dc, da, heavy]));
check('предел блокировок', await busy(c, 130, 'select set_blocked($1,true)', [a]));
check('предел запросов ключей', await busy(c, 610, 'select people($1)', [[a]]));
check('предел управления', await busy(b, 130, 'select rename_server($1,$2)', [s, 'x']) === false);
check('ящика больше нет', (await db.query(`select count(*)::int n from pg_proc where proname in ('send_messages','fetch_mail','ack_mail','envelope')`)).rows[0].n === 0);
let hit = false;
for (let i = 0; i < 40; i++) {
  try {
    await as(c, `select find_user('bob')`);
  } catch (e) {
    hit = e.message.includes('too_fast');
    break;
  }
}
check('предел поиска', hit);
for (let i = 10; i < 25; i++) await as(b, 'select register_device($1)', [key(i)]).catch(() => {});
check('не больше 10 устройств', (await one(b, 'select my_devices()')).length <= 10);
await as(a, 'select set_name($1)', ['Алиса']);
check('имя', (await one(a, 'select me()')).name === 'Алиса');
await fails('пустое имя', () => as(a, `select set_name('  ')`));
await as(a, 'select delete_account()');
check('аккаунт удалён', (await db.query('select count(*)::int n from p2call.servers')).rows[0].n === 0);
// Тот же запрос, которым настройку проверяет агент по docs/SUPABASE_AGENT.md.
const guide = readFileSync(new URL('../../docs/SUPABASE_AGENT.md', import.meta.url), 'utf8');
const report = (await db.query(/```sql\n([\s\S]*?)```/.exec(guide)[1])).rows;
for (const row of report) check('инструкция: ' + row.check, row.ok);
check('инструкция проверяет всё', report.length === 7);
console.log({ ok, bad });
process.exit(bad ? 1 : 0);
