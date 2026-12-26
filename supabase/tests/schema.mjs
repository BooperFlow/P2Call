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
// почта
const mid = '11111111-1111-4111-8111-111111111111';
const send = (u, from, ch, items) =>
  one(u, 'select send_messages($1,$2,$3)', [from, ch, JSON.stringify(items)]);
check('письмо', (await send(a, da, null, [{ id: mid, to: db1, body: 'abc' }])) === 1);
await fails(
  'от чужого устройства',
  () => send(a, db1, null, [{ id: mid, to: dc, body: 'x' }]),
  'unknown_device',
);
await fails('пустая посылка', () => send(a, da, null, []), 'bad_request');
let mail = await one(b, 'select fetch_mail($1)', [db1]);
check(
  'почта',
  mail.length === 1 &&
    mail[0].from === a &&
    mail[0].device === da &&
    mail[0].body === 'abc' &&
    typeof mail[0].at === 'number',
);
await fails('чужая почта', () => as(c, 'select fetch_mail($1)', [db1]), 'unknown_device');
await as(c, 'select ack_mail($1,$2)', [dc, [mail[0].mail]]);
check('чужое не удалить', (await one(b, 'select fetch_mail($1)', [db1])).length === 1);
await as(b, 'select ack_mail($1,$2)', [db1, [mail[0].mail]]);
check('ack', (await one(b, 'select fetch_mail($1)', [db1])).length === 0);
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
check('блок: письмо', (await send(a, da, null, [{ id: mid, to: db1, body: 'abc' }])) === 0);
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
const [txt, vox] = my[0].channels.map((x) => x.id);
check(
  'в канал',
  (await send(b, db1, txt, [
    { id: mid, to: da, body: 'q' },
    { id: mid, to: dc, body: 'q' },
  ])) === 1,
);
await fails('не участник пишет', () => send(c, dc, txt, [{ id: mid, to: da, body: 'q' }]), 'not_member');
check('чат голосового канала', (await send(a, da, vox, [{ id: mid, to: db1, body: 'q' }])) === 1);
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
await fails('старое приглашение', () => as(b, 'select join_server($1)', [inv]), 'bad_invite');
for (const t of [
  'profiles',
  'devices',
  'mailbox',
  'members',
  'servers',
  'channels',
  'blocks',
  'contacts',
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
for (const q of ['select me()', 'select my_servers()', 'select my_contacts()', `select find_user('bob')`, 'select ice_servers()'])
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
