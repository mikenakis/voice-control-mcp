import json, sys
for l in open(sys.argv[1]):
    try: d = json.loads(l)
    except Exception: print("RAW", l[:120]); continue
    t, s = d.get('type'), d.get('subtype', '')
    if t == 'rate_limit_event': continue
    x = ''
    if t == 'assistant':
        x = [(c['type'], (c.get('text') or c.get('name') or '')[:100], c.get('input') if c['type']=='tool_use' else '') for c in d['message']['content']]
    elif t == 'user':
        x = [(c.get('type'), str(c.get('content'))[:120], c.get('is_error')) for c in d['message']['content'] if isinstance(c, dict)]
    elif t == 'result':
        x = {k: d.get(k) for k in ('is_error','num_turns','result','session_id','permission_denials','stop_reason')}
    elif t == 'system' and s == 'init':
        x = {k: d.get(k) for k in ('session_id','permissionMode')}
    else:
        x = {k: v for k, v in d.items() if k not in ('type','subtype','uuid','session_id')}
        x = str(x)[:300]
    print(t, s, x)
