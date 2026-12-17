//! Live check of instant commands (no model): runs one spoken-style request in an open app through the real helper.
//!   cargo run -p bhai-core --example instantcheck -- <bhai-control helper> <app bundle id> "<request>" [auto|ask] [deny]
//! "auto" = the chat is in Auto (plain clicks, scrolls and moving keys run without a card); cards are answered
//! automatically (allow, or deny with "deny") and printed.

use std::sync::{Arc, Mutex};

use bhai_core::agent::{self, Approvals, Decision, Event, Host, RunCtx};
use bhai_core::model::*;
use tokio_util::sync::CancellationToken;

struct Print {
    approvals: Mutex<Option<Approvals>>,
    deny: bool,
}

impl Host for Print {
    fn emit(&self, e: Event) {
        match &e {
            Event::Approval { approval_id, kind, summary, .. } => {
                println!("CARD {kind}: {summary}");
                let a = self.approvals.lock().unwrap().clone().unwrap();
                let (id, deny) = (approval_id.clone(), self.deny);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    a.answer(&id, if deny { Decision::Deny("not now".into()) } else { Decision::Allow });
                });
            }
            Event::Message { message: m } => match m.role {
                Role::Assistant if !m.content.is_empty() => println!("ANSWER: {}", m.content),
                Role::Assistant => println!("CALL: {:?}", m.tool_calls.iter().map(|c| format!("{}({})", c.name, c.arguments)).collect::<Vec<_>>()),
                Role::Tool => {
                    let t = m.tool.as_ref().unwrap();
                    println!("  -> [{:?}] {}: {}", t.status, t.summary, m.content.chars().take(160).collect::<String>().replace('\n', " | "));
                }
                Role::User => {}
            },
            Event::Pointer { x, y, label, guide } => println!("POINTER {x:.0},{y:.0} {label:?} guide={guide}"),
            Event::Progress { text } if !text.is_empty() => println!("PROGRESS {text}"),
            _ => {}
        }
    }
    fn save(&self, _c: &Chat) -> bhai_core::Result<()> {
        Ok(())
    }
}

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (helper, app, request) = (&a[1], &a[2], &a[3]);
    let auto = a.get(4).is_none_or(|s| s == "auto");
    let deny = a.get(5).is_some_and(|s| s == "deny");
    let mut user = Message::new(Role::User);
    user.content = request.clone();
    user.attachments = vec![Attachment { name: bhai_core::instant::FRONT_APP.into(), text: format!("When the user spoke, the app in front was {app} ({app}).") }];
    let chat = Chat { id: bhai_core::new_id(), project_id: None, title: "Voice".into(), mode: Mode::Work, effort: None, created: 0, updated: 0, messages: vec![user], summary: None, overview: None, image_mode: false, image_size: String::new(), side_of: None, agent: None, api: None, suggest: None, pinned: false, archived: false };
    let Some((target, steps)) = agent::instant_steps(&chat, app, app) else {
        println!("NOT INSTANT: the model would answer this one.");
        return;
    };
    println!("INSTANT in {target}: {steps:?}");
    let approvals = Approvals::default();
    let host = Arc::new(Print { approvals: Mutex::new(Some(approvals.clone())), deny });
    let tmp = std::env::temp_dir().join("bhai-instantcheck");
    std::fs::create_dir_all(&tmp).unwrap();
    let rc = RunCtx { cancel: CancellationToken::new(), approvals, perms: Default::default(), browser: None, sites: Default::default(), chrome: None, chrome_default: false, chrome_sites: Default::default(), last_browser: Default::default(), image: None, image_online: None, tasks: None, devservers: None, memory: None, tainted: Default::default(), servers: None, mail: None, mcp: None, web: false, agent_compact: true, suggest: false, scratch: None, render_tmp: None, web_always: None, outside: None, made: None, ocr: None, mac: Some(bhai_core::mac::Mac { helper: helper.into(), tmp, state: Default::default(), talk: None }), vision_later: None };
    if auto {
        rc.perms.set(true, true, false);
    }
    agent::run_instant(host, chat, rc, target, steps).await;
}
