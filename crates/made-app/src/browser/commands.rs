//! Answers the agents' browser commands: which browser belongs to the
//! conversation of a command, once it may start.

use made_platform::browser_endpoint::{Answer, Claim, Endpoint, Incoming, Reply, Request};

use super::pool::Known;
use super::*;

/// What this Made knows of a conversation, waiting for the report of a new one.
/// Well below the helper's own limit for all of it.
const CLAIM_WAIT: Duration = Duration::from_secs(3);

/// Publish this Made to the commands of the user's agents, and answer them
/// until the pool ends.
pub(super) fn serve(pool: &Arc<Pool>, data_dir: &Path) -> std::io::Result<Arc<Endpoint>> {
    let endpoint = Arc::new(Endpoint::publish(data_dir, pool.cli())?);
    let (pool, questions) = (Arc::downgrade(pool), Arc::clone(&endpoint));
    std::thread::Builder::new()
        .name("made-browser-commands".to_owned())
        .spawn(move || {
            while let (Some(question), Some(pool)) = (questions.next(), pool.upgrade()) {
                // One that waits for the user must not hold up the others. The
                // endpoint limits how many there are.
                let _ = std::thread::Builder::new()
                    .name("made-browser-command".to_owned())
                    .spawn(move || match question {
                        Incoming::Claim(request, reply) => reply.send(claim(&pool, &request)),
                        Incoming::Command(request, reply) => answer(&pool, &request, reply),
                    });
            }
        })?;
    Ok(endpoint)
}

/// The conversation of a command, if its agent is one of Made's.
fn conversation(pool: &Pool, request: &Request) -> Option<Conversation> {
    let agent = integration(&request.agent)?.descriptor().key;
    Some(pool.root(&Conversation {
        agent,
        id: request.conversation.clone(),
    }))
}

fn claim(pool: &Pool, request: &Request) -> Claim {
    let deadline = Instant::now() + CLAIM_WAIT;
    let known = conversation(pool, request)
        .map(|conversation| pool.known(&conversation, &request.ancestors, deadline));
    match known {
        Some(Known::HasBrowser) => Claim::HasBrowser,
        Some(Known::Shown(ago)) => Claim::Shown { ago },
        Some(Known::Ancestor(distance)) => Claim::Ancestor { distance },
        Some(Known::No) | None => Claim::None,
    }
}

fn answer(pool: &Pool, request: &Request, reply: Reply<Answer>) {
    let found = conversation(pool, request)
        .and_then(|conversation| pool.for_command(&conversation, &request.ancestors));
    let start = match found {
        None => return reply.send(Answer::Unknown),
        Some(Err(reason)) => return reply.send(Answer::Refused(reason)),
        Some(Ok(start)) => start,
    };
    if start.wait_ready(&|| !reply.is_gone()) {
        let cli = pool.cli().to_path_buf();
        let env = start.launcher.env();
        reply.send(Answer::Run { cli, env });
        *lock(&start.shared.used) = Some(Instant::now());
        pool.wake();
    } else {
        // The helper reads this only when it still waits.
        reply.send(Answer::Refused(
            "The user closed this conversation's browser.".to_owned(),
        ));
    }
}
