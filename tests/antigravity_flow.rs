//! Disposable host with scripted agy and Codex. No provider calls, logins or shared state.
mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;

const MODEL: &str = "gemini-4-neon-high";

fn fake_cli(dir: &Path) -> String {
    let script = dir.join("fake.py");
    std::fs::write(
        &script,
        r#"
import json, os, sys
from pathlib import Path
base = Path(__file__).parent
if sys.argv[1] == 'models':
    assert 'GEMINI_API_KEY' not in os.environ
    print('Fetching available models...')
    if (base/'offline').exists():
        print('DO-NOT-EXPOSE',file=sys.stderr)
        sys.exit(1)
    print('gemini-4-neon-high\tGemini Neon (High)')
    print('gemini-4-carbon-medium\tGemini Carbon (Medium)')
    sys.exit()
codex = sys.argv[1] == 'app-server'
if not codex:
    assert sys.argv[1] == 'acp' and '--stdio' in sys.argv
    assert '--dangerously-skip-permissions' not in sys.argv
    assert 'GEMINI_API_KEY' not in os.environ
def send(**kw):
    print(json.dumps(dict(jsonrpc='2.0',**kw)),flush=True)
def update(event,**kw):
    send(method='session/update',params=dict(sessionId='sid',update=dict(sessionUpdate=event,**kw)))
def options(value):
    return [dict(id='chooser',category='model',type='select',currentValue=value,options=[
        dict(value='gemini-4-neon-high'),dict(value='gemini-4-carbon-medium')])]
def finish(text):
    update('agent_message_chunk',content=dict(type='text',text=text))
    send(id=turn,result=dict(stopReason='end_turn',usage=dict(inputTokens=60,outputTokens=5)))
confirmed=False
for line in sys.stdin.buffer:
    msg=json.loads(line)
    method=msg.get('method')
    i=msg.get('id')
    p=msg.get('params',{})
    if codex:
        if method=='initialize': send(id=i,result={})
        if method=='thread/start': send(id=i,result=dict(thread=dict(id='thread'),model=p['model']))
        if method=='turn/start':
            send(id=i,result=dict(turn=dict(id='turn')))
            send(method='item/completed',params=dict(threadId='thread',turnId='turn',item=dict(type='agentMessage',id='m',text='mock-codex')))
            send(method='turn/completed',params=dict(threadId='thread',turn=dict(id='turn',status='completed')))
        continue
    if method=='initialize':
        assert p['protocolVersion']==1
        send(id=i,result=dict(protocolVersion=1,agentCapabilities=dict(mcpCapabilities=dict(http=True),sessionCapabilities=dict(resume={}))))
    elif method in ('session/new','session/resume'):
        assert Path(p['cwd']).samefile(Path.cwd())
        h={v['name']:v['value'] for v in p['mcpServers'][0]['headers']}
        assert h['Authorization'].startswith('Bearer ') and h['X-Console-Node']
        if method=='session/resume':
            assert p['sessionId']=='sid'
            update('agent_message_chunk',content=dict(type='text',text='replay'))
        send(id=i,result=dict(sessionId='sid',configOptions=options('gemini-4-carbon-medium')))
    elif method=='session/set_config_option':
        assert p['sessionId']=='sid' and p['configId']=='chooser'
        assert p['value']=='gemini-4-neon-high'
        confirmed=True
        send(id=i,result=dict(configOptions=options(p['value'])))
    elif method=='session/prompt':
        assert confirmed and p['sessionId']=='sid'
        turn=i
        text=p['prompt'][0]['text']
        if text.endswith('permission') or text.endswith('cancel-me'):
            send(id='card',method='session/request_permission',params=dict(sessionId='sid',
                toolCall=dict(toolCallId='tool',title='Bash',kind='execute',rawInput=dict(command='bun test')),
                options=[dict(kind=k,optionId=k) for k in ['allow_always','allow_once','reject_once']]))
        else:
            update('usage_update',used=81,size=1000000)
            update('agent_thought_chunk',content=dict(type='text',text='planning'))
            update('tool_call',toolCallId='read',title='Read',kind='read',rawInput=dict(path='README.md'))
            update('tool_call_update',toolCallId='read',status='completed',rawOutput='done')
            finish('mock-agy '+h['X-Console-Node'])
    elif method=='session/cancel':
        (base/'cancelled').touch()
        send(id=turn,result=dict(stopReason='cancelled'))
    elif i=='card':
        result=msg['result']['outcome']
        if result['outcome']=='selected': finish(result['optionId'])
"#,
    )
    .unwrap();
    let bin = dir.join(if cfg!(windows) { "fake.cmd" } else { "fake" });
    if cfg!(windows) {
        std::fs::write(&bin, "@echo off\r\npython -I \"%~dp0fake.py\" %*\r\n").unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&bin, "#!/bin/sh\nexec python3 -I \"$(dirname \"$0\")/fake.py\" \"$@\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin.to_string_lossy().into_owned()
}

fn catalog(m: &Value) -> Option<&Value> {
    if m["type"] != "hello" {
        return None;
    }
    m["engines"].as_array()?.iter().find(|e| e["name"] == "antigravity")
}

#[tokio::test]
async fn mixed_children() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects/demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "fixture").unwrap();
    init_repo(&project);
    let bin = fake_cli(dir.path());
    let home = dir.path().to_str().unwrap();
    let srv = start_server_with(
        dir.path(),
        "1",
        &[
            ("HOME", home),
            ("USERPROFILE", home),
            ("CODEX_HOME", home),
            ("ENGINES", "mock,antigravity,codex"),
            ("CODEX_BIN", &bin),
            ("AGY_BIN", &bin),
            ("HEALTH_CHECK_MINUTES", "0"),
            ("ENGINE_ENV_UNSET", "default"),
            ("GEMINI_API_KEY", "fixture"),
        ],
    )
    .await;
    let mut ui = Browser::connect(&srv.base).await;
    let hello = ui.wait("models", |m| catalog(m).is_some_and(|e| e["available"] == true)).await;
    let info = catalog(&hello).unwrap();
    assert_eq!(info["defaultModel"], MODEL);
    assert_eq!(info["models"], json!([MODEL, "gemini-4-carbon-medium"]));
    ui.send(json!({"op":"spawn","main":true,"title":"Parent","engine":"mock"})).await;
    let t = ui.wait("parent", |m| node_titled(m, "Parent").is_some()).await;
    let parent = node_titled(&t, "Parent").unwrap()["id"].as_str().unwrap();
    let delegate =
        |engine: &str, model: &str| json!({"project":"demo","engine":engine,"model":model,"title":engine,"mode":"ask","brief":"review fixture"});
    let cc = call(&srv, Some(parent), "delegate", delegate("codex", "gpt-6.3-astra")).await.unwrap();
    let cid = cc["id"].as_str().unwrap();
    ui.wait("codex", |m| text_has(m, cid, "mock-codex")).await;
    // The live fixture has Neon and Carbon but no Helium. No class substitution.
    let mut request = json!({"project":"demo","engine":"antigravity","title":"antigravity","mode":"ask",
                             "brief":"review fixture","task_class":"review"});
    let missing = call(&srv, Some(parent), "delegate", request.clone()).await.unwrap_err();
    assert!(missing.contains("gemini-helium-high"), "{missing}");
    request["task_class"] = json!("feature");
    let ag = call(&srv, Some(parent), "delegate", request).await.unwrap();
    assert_eq!(ag["engine"], "antigravity");
    assert_eq!(ag["model"], MODEL);
    assert_eq!(ag["effort"], "");
    let id = ag["id"].as_str().unwrap();
    assert_ne!(ag["cwd"], cc["cwd"]);
    assert!(!same_path(ag["cwd"].as_str().unwrap(), &project));
    ui.wait("agy", |m| text_has(m, id, &format!("mock-agy {id}"))).await;
    ui.wait("end", |m| turn_end(m, id)).await;
    assert!(!ui.seen(|m| ev(m, id, "thinking")).is_empty());
    assert!(!ui.seen(|m| ev(m, id, "tool_call")).is_empty());
    let nested = call(
        &srv,
        Some(id),
        "spawn_agent",
        json!({
            "engine":"codex", "model":"gpt-6.3-astra", "title":"Astra diagnosis", "prompt":"Inspect fixture"
        }),
    )
    .await
    .unwrap();
    assert_eq!(nested["parent"], id);
    assert_eq!(nested["engine"], "codex");
    assert_ne!(nested["cwd"], ag["cwd"]);
    ui.wait("nested codex", |m| text_has(m, nested["id"].as_str().unwrap(), "mock-codex"))
        .await;
    for (text, decision, expected) in [
        ("permission", "deny", "reject_once"),
        ("permission", "allow", "allow_once"),
        ("cancel-me", "", ""),
    ] {
        ui.send(json!({"op":"send","node":id,"text":text})).await;
        let card = ui.wait("approval", |m| ev(m, id, "approval")).await;
        if decision.is_empty() {
            ui.send(json!({"op":"interrupt","node":id})).await;
        } else {
            ui.send(json!({"op":"approve","node":id,"id":card["event"]["id"],"decision":decision}))
                .await;
            ui.wait("result", |m| text_has(m, id, expected)).await;
        }
        ui.wait("done", |m| turn_end(m, id)).await;
    }
    assert!(dir.path().join("cancelled").exists());
    for op in [
        json!({"op":"engine","node":cid,"engine":"antigravity"}),
        json!({"op":"engine","node":cid,"engine":"antigravity","model":MODEL,"effort":"low"}),
        json!({"op":"model","node":id,"model":"bad"}),
        json!({"op":"model","node":id,"model":MODEL,"effort":"high"}),
    ] {
        ui.send(op).await;
        ui.wait("reject", |m| {
            m["type"] == "toast" && m["level"] == "error" && m["text"].as_str().unwrap_or("").contains("Antigravity")
        })
        .await;
    }
    ui.send(json!({"op":"end","node":id})).await;
    ui.send(json!({"op":"send","node":id,"text":"resume"})).await;
    ui.wait("resume", |m| text_has(m, id, "mock-agy")).await;
    ui.wait("done", |m| turn_end(m, id)).await;
    assert!(ui.seen(|m| text_has(m, id, "replay")).is_empty());
    // A Codex child can switch to the same exact Google model without carrying effort.
    ui.send(json!({"op":"engine","node":cid,"engine":"antigravity","model":MODEL})).await;
    ui.send(json!({"op":"send","node":cid,"text":"switch"})).await;
    ui.wait("switched", |m| text_has(m, cid, &format!("mock-agy {cid}"))).await;
    ui.wait("switch done", |m| turn_end(m, cid)).await;
    std::fs::write(dir.path().join("offline"), "").unwrap();
    ui.send(json!({"op":"engine_settings","engine":"antigravity","settings":{"refresh_models":true}}))
        .await;
    let hello = ui.wait("failed refresh", |m| catalog(m).is_some_and(|e| e["available"] == false)).await;
    assert!(!hello.to_string().contains("DO-NOT-EXPOSE"));
    ui.send(json!({"op":"resume","node":id})).await;
    ui.wait("reject unavailable", |m| {
        m["type"] == "toast" && m["level"] == "error" && m["text"].as_str().unwrap_or("").contains("agy models")
    })
    .await;
}
