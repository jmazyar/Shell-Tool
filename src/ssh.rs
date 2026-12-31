//! SSH connections: signing in, terminals, commands, and forwarded ports.

use crate::ask::{Field, Question, ask_for, cancelled};
use crate::link::Link;
use crate::session::{Input, Inputs, Output, Sink};
use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse as Reply};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, Disconnect, MethodKind, client};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);
/// How long a program may need to end when it should.
pub const PATIENCE: Duration = Duration::from_secs(5);

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("ssh")
        .build()
        .expect("the threads for SSH can be started")
});

/// Waits for `work`. Not to be called from within `RUNTIME`.
pub fn wait_for<T>(work: impl Future<Output = T>) -> T {
    RUNTIME.block_on(work)
}

pub fn error(error: russh::Error) -> io::Error {
    match error {
        russh::Error::IO(error) => error,
        russh::Error::Disconnect | russh::Error::HUP | russh::Error::SendError => lost(),
        error => io::Error::other(error.to_string()),
    }
}

fn lost() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "The connection was lost.")
}

struct Client {
    link: Weak<Link>,
    address: String,
    /// Whether the user did not trust the server.
    refused: Arc<Mutex<bool>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Certificates are never asked for.
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let Some(link) = self.link.upgrade() else {
            return Ok(false);
        };
        let mut plain = key.clone();
        plain.set_comment("");
        let text = plain.to_openssh().map_err(keys::Error::from)?;
        let print = format!("{} {}", key.algorithm(), key.fingerprint(HashAlg::Sha256));
        // Waits for the user.
        let trusted =
            tokio::task::block_in_place(|| link.trusts(&self.address, text.trim(), &print));
        *crate::link::lock(&self.refused) = !trusted;
        Ok(trusted)
    }
}

pub struct Connection {
    handle: Handle<Client>,
    /// Lines for the terminal, such as forwarded ports.
    pub notes: Vec<String>,
    forwards: Mutex<Vec<JoinHandle<()>>>,
    /// Kept open for as long as this one needs it.
    _through: Option<Arc<Connection>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        for forward in crate::link::lock(&self.forwards).drain(..) {
            forward.abort();
        }
    }
}

impl Connection {
    pub fn open(link: &Link, through: Option<Arc<Self>>) -> io::Result<Arc<Self>> {
        let user = match &link.known().user {
            user if user.is_empty() => {
                let user = ask_for(&link.asker, &link.profile.title(), "User name", false)?;
                link.remember(|p| p.user.clone_from(&user));
                user
            }
            user => user.clone(),
        };
        // The handler needs its own, because it stays with the connection.
        let own = Link::new(
            link.profile.clone(),
            None,
            Arc::clone(&link.asker),
            Arc::clone(&link.hosts),
        );
        wait_for(Self::connect(link, own, &user, through))
    }

    async fn connect(
        link: &Link,
        own: Arc<Link>,
        user: &str,
        through: Option<Arc<Self>>,
    ) -> io::Result<Arc<Self>> {
        let profile = &link.profile;
        let (host, port) = (profile.host.trim(), profile.port);
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(30));
        config.keepalive_max = 3;
        config.nodelay = true;
        let config = Arc::new(config);
        let refused = Arc::new(Mutex::new(false));
        let client = Client {
            link: Arc::downgrade(&own),
            address: format!("{host}:{port}"),
            refused: Arc::clone(&refused),
        };
        let connected = if let Some(through) = &through {
            let channel = through
                .handle
                .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                .await
                .map_err(error)?;
            client::connect_stream(config, channel.into_stream(), client).await
        } else {
            let stream = timeout(WAIT, TcpStream::connect((host, port)))
                .await
                .map_err(|_| no_answer())??;
            let _ = stream.set_nodelay(true);
            client::connect_stream(config, stream, client).await
        };
        let mut handle = connected.map_err(|e| {
            if *crate::link::lock(&refused) {
                cancelled()
            } else {
                error(e)
            }
        })?;
        sign_in(&mut handle, link, user).await?;

        // Those that are not valid were refused when the profile was saved.
        let forwards = forwards(&profile.forwards).unwrap_or_default();
        let mut notes = Vec::new();
        let mut listeners = Vec::new();
        for forward in forwards {
            match TcpListener::bind((forward.at.as_str(), forward.port)).await {
                Ok(listener) => {
                    notes.push(format!("Forwarding {forward}"));
                    listeners.push((forward, listener));
                }
                Err(error) => notes.push(format!("Not forwarding {forward}: {error}")),
            }
        }
        let connection = Arc::new(Self {
            handle,
            notes,
            forwards: Mutex::default(),
            _through: through,
        });
        let tasks = listeners.into_iter().map(|(forward, listener)| {
            let connection = Arc::downgrade(&connection);
            tokio::spawn(listen(listener, forward, connection))
        });
        crate::link::lock(&connection.forwards).extend(tasks);
        Ok(connection)
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub fn close(&self) {
        let goodbye = self.handle.disconnect(Disconnect::ByApplication, "", "");
        let _ = wait_for(async { timeout(Duration::from_secs(2), goodbye).await });
    }

    pub async fn channel(&self) -> io::Result<Channel<client::Msg>> {
        self.handle.channel_open_session().await.map_err(error)
    }

    /// Runs a command. Returns what it printed.
    pub fn run(&self, command: &str) -> io::Result<Done> {
        self.feed(command, b"")
    }

    /// Runs a command that reads `input`.
    pub fn feed(&self, command: &str, input: &[u8]) -> io::Result<Done> {
        wait_for(async {
            let mut channel = self.channel().await?;
            channel.exec(true, command).await.map_err(error)?;
            if !input.is_empty() {
                // If it stops to read, its messages tell why.
                let _ = channel.data_bytes(input.to_vec()).await;
                let _ = channel.eof().await;
            }
            let mut done = Done::default();
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => done.output.extend_from_slice(&data),
                    ChannelMsg::ExtendedData { data, .. } => done.errors.extend_from_slice(&data),
                    ChannelMsg::ExitStatus { exit_status } => done.status = Some(exit_status),
                    ChannelMsg::Failure => {
                        return Err(io::Error::other("The server does not run commands."));
                    }
                    _ => {}
                }
            }
            Ok(done)
        })
    }

    /// Runs a command, and passes on what it prints as it comes.
    pub fn stream(
        &self,
        command: &str,
        to: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut channel = wait_for(async {
            let channel = self.channel().await?;
            channel.exec(true, command).await.map_err(error)?;
            io::Result::Ok(channel)
        })?;
        let mut done = Done::default();
        while let Some(message) = wait_for(channel.wait()) {
            match message {
                ChannelMsg::Data { data } => {
                    if let Err(error) = to(&data) {
                        let _ = wait_for(channel.close());
                        return Err(error);
                    }
                }
                ChannelMsg::ExtendedData { data, .. } => done.errors.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => done.status = Some(exit_status),
                _ => {}
            }
        }
        done.worked().map(drop)
    }

    /// The same for a command that runs until its input ends. That is when
    /// `going` returns false.
    pub fn follow(
        &self,
        command: &str,
        input: &[u8],
        going: &dyn Fn() -> bool,
        to: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<Done> {
        let mut channel = wait_for(async {
            let channel = self.channel().await?;
            channel.exec(true, command).await.map_err(error)?;
            if !input.is_empty() {
                channel.data_bytes(input.to_vec()).await.map_err(error)?;
            }
            io::Result::Ok(channel)
        })?;
        let mut done = Done::default();
        let mut problem = None;
        let mut ends = None;
        loop {
            if ends.is_none() && (problem.is_some() || !going()) {
                let _ = wait_for(channel.eof());
                ends = Some(Instant::now() + PATIENCE);
            }
            if ends.is_some_and(|ends| Instant::now() > ends) {
                let _ = wait_for(channel.close());
                break;
            }
            // Looks again at `going` when nothing comes.
            let next = async { timeout(Duration::from_millis(200), channel.wait()).await };
            let message = match wait_for(next) {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(_) => continue,
            };
            match message {
                ChannelMsg::Data { data } if problem.is_none() => problem = to(&data).err(),
                ChannelMsg::ExtendedData { data, .. } => done.errors.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => done.status = Some(exit_status),
                ChannelMsg::Failure => {
                    return Err(io::Error::other("The server does not run commands."));
                }
                _ => {}
            }
        }
        match problem {
            Some(problem) => Err(problem),
            None if ends.is_none() && self.is_closed() => Err(lost()),
            None => Ok(done),
        }
    }

    /// Runs a shell until it ends, or `inputs` is closed.
    pub fn shell(
        &self,
        size: (u16, u16),
        command: &str,
        mut inputs: Inputs,
        sink: &Sink,
    ) -> io::Result<()> {
        wait_for(async {
            let channel = self.channel().await?;
            let (columns, rows) = (u32::from(size.0), u32::from(size.1));
            channel
                .request_pty(true, "xterm-256color", columns, rows, 0, 0, &[])
                .await
                .map_err(error)?;
            channel.request_shell(true).await.map_err(error)?;
            if !command.is_empty() {
                let line = format!("{}\r", command.trim_end().replace('\n', "\r"));
                channel.data_bytes(line.into_bytes()).await.map_err(error)?;
            }
            // Two tasks, because sending can take long when much is pasted.
            let (mut from, to) = channel.split();
            let typing = tokio::spawn(async move {
                while let Some(input) = inputs.recv().await {
                    let sent = match input {
                        Input::Data(data) => to.data_bytes(data).await,
                        Input::Resize(columns, rows) => {
                            to.window_change(columns.into(), rows.into(), 0, 0).await
                        }
                    };
                    if sent.is_err() {
                        return;
                    }
                }
                let _ = to.close().await;
            });
            let mut ended = false;
            while let Some(message) = from.wait().await {
                match message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        tokio::task::block_in_place(|| sink(Output::Data(&data)));
                    }
                    ChannelMsg::ExitStatus { .. }
                    | ChannelMsg::ExitSignal { .. }
                    | ChannelMsg::Close => ended = true,
                    ChannelMsg::Failure => {
                        typing.abort();
                        return Err(io::Error::other("The server does not offer a terminal."));
                    }
                    _ => {}
                }
            }
            typing.abort();
            if ended { Ok(()) } else { Err(lost()) }
        })
    }
}

fn no_answer() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "The server does not answer.")
}

/// What a command printed.
#[derive(Debug, Default)]
pub struct Done {
    pub status: Option<u32>,
    pub output: Vec<u8>,
    pub errors: Vec<u8>,
}

impl Done {
    /// The output, if the command worked.
    pub fn worked(self) -> io::Result<Vec<u8>> {
        if self.status == Some(0) {
            return Ok(self.output);
        }
        let text = String::from_utf8_lossy(&self.errors);
        let text = text.trim();
        Err(io::Error::other(if text.is_empty() {
            "The command failed on the server.".to_owned()
        } else {
            text.to_owned()
        }))
    }
}

/// How far signing in is.
struct Progress {
    /// What the server still accepts.
    methods: Vec<MethodKind>,
    inside: bool,
}

impl Progress {
    fn take(&mut self, result: &AuthResult) {
        match result {
            AuthResult::Success => self.inside = true,
            AuthResult::Failure {
                remaining_methods, ..
            } => self.methods = remaining_methods.iter().copied().collect(),
        }
    }

    fn accepts(&self, method: MethodKind) -> bool {
        !self.inside && self.methods.contains(&method)
    }
}

async fn sign_in(handle: &mut Handle<Client>, link: &Link, user: &str) -> io::Result<()> {
    let known = link.known();
    let mut progress = Progress {
        methods: Vec::new(),
        inside: false,
    };
    // Tells what the server accepts.
    progress.take(&handle.authenticate_none(user).await.map_err(error)?);

    let mut key_problem = None;
    if progress.accepts(MethodKind::PublicKey) && !known.key.trim().is_empty() {
        match own_key(link, &known.key, &known.passphrase) {
            Ok(key) => {
                let hash = handle.best_supported_rsa_hash().await.map_err(error)?;
                let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash.flatten());
                let result = handle.authenticate_publickey(user, key).await;
                progress.take(&result.map_err(error)?);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            // Perhaps a password works.
            Err(error) => key_problem = Some(error),
        }
    }
    if progress.accepts(MethodKind::PublicKey) && known.agent {
        with_agent(handle, user, &mut progress).await?;
    }
    if progress.accepts(MethodKind::Password) {
        let mut password = known.password.clone();
        for _ in 0..3 {
            if password.is_empty() {
                password = asked(link, "Password", &key_problem)?;
            }
            let result = handle.authenticate_password(user, password.as_str()).await;
            let result = result.map_err(error)?;
            progress.take(&result);
            // The server may want something else as well.
            let partly = matches!(
                result,
                AuthResult::Failure {
                    partial_success: true,
                    ..
                }
            );
            if progress.inside || partly {
                link.remember(|p| p.password.clone_from(&password));
                break;
            }
            password.clear();
            if !progress.accepts(MethodKind::Password) {
                break;
            }
        }
    }
    // Where passwords were wrong three times, asking in another way is no help.
    let wrong = progress.accepts(MethodKind::Password);
    if !wrong && progress.accepts(MethodKind::KeyboardInteractive) {
        answer_questions(handle, link, user, &mut progress).await?;
    }
    if progress.inside {
        return Ok(());
    }
    Err(key_problem.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The server did not accept the user name, password, or key.",
        )
    }))
}

fn asked(link: &Link, label: &str, problem: &Option<io::Error>) -> io::Result<String> {
    let title = link.profile.title();
    tokio::task::block_in_place(|| {
        let answer = (link.asker)(Question {
            title,
            text: problem
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            fields: vec![Field {
                label: label.to_owned(),
                secret: true,
            }],
            choices: vec!["OK".to_owned()],
            warning: false,
        });
        let answer = answer.and_then(|answer| answer.values.into_iter().next());
        answer.ok_or_else(cancelled)
    })
}

/// Reads a private key, and asks for its passphrase when it needs one.
fn own_key(link: &Link, path: &str, passphrase: &str) -> io::Result<keys::PrivateKey> {
    let path = path.trim();
    let path = match path.strip_prefix("~/").or(path.strip_prefix("~\\")) {
        Some(rest) => crate::files::Local::home().join(rest),
        None => PathBuf::from(path),
    };
    let bad =
        |e: keys::Error| io::Error::other(format!("The key {} can't be used: {e}", path.display()));
    let first = Some(passphrase).filter(|passphrase| !passphrase.is_empty());
    let mut result = keys::load_secret_key(&path, first);
    // Once it asked for one, any other error means that it was wrong.
    let mut encrypted = first.is_some();
    for _ in 0..3 {
        match result {
            Ok(key) => return Ok(key),
            Err(keys::Error::IO(error)) => {
                return Err(io::Error::other(format!("{}: {error}", path.display())));
            }
            // Which error a wrong passphrase gives depends on the kind of key.
            Err(error) => {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                encrypted |=
                    matches!(error, keys::Error::KeyIsEncrypted) || text.contains("ENCRYPTED");
                if !encrypted {
                    return Err(bad(error));
                }
            }
        }
        let typed = asked(link, "Passphrase of the key", &None)?;
        result = keys::load_secret_key(&path, Some(&typed));
        if result.is_ok() {
            link.remember(|p| p.passphrase = typed);
        }
    }
    result.map_err(|_| io::Error::other("This is not the passphrase of the key."))
}

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn agent() -> Option<Agent> {
    #[cfg(unix)]
    return Some(AgentClient::connect_env().await.ok()?.dynamic());
    #[cfg(windows)]
    {
        let pipe = r"\\.\pipe\openssh-ssh-agent";
        let own = timeout(
            Duration::from_secs(2),
            AgentClient::connect_named_pipe(pipe),
        )
        .await;
        if let Ok(Ok(agent)) = own {
            return Some(agent.dynamic());
        }
        let pageant = AgentClient::connect_pageant().await.ok()?;
        return Some(pageant.dynamic());
    }
    #[cfg(not(any(unix, windows)))]
    None
}

async fn with_agent(
    handle: &mut Handle<Client>,
    user: &str,
    progress: &mut Progress,
) -> io::Result<()> {
    let Some(mut agent) = agent().await else {
        return Ok(());
    };
    let Ok(identities) = agent.request_identities().await else {
        return Ok(());
    };
    let hash = handle.best_supported_rsa_hash().await.map_err(error)?;
    // Servers close the connection after a few wrong keys.
    for identity in identities.into_iter().take(4) {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = hash.flatten().filter(|_| key.algorithm().is_rsa());
        let result = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await;
        // One that the agent can't use does not stop the others.
        if let Ok(result) = result {
            progress.take(&result);
        }
        if !progress.accepts(MethodKind::PublicKey) {
            break;
        }
    }
    Ok(())
}

/// Shows the questions of the server, such as for a code from an app.
async fn answer_questions(
    handle: &mut Handle<Client>,
    link: &Link,
    user: &str,
    progress: &mut Progress,
) -> io::Result<()> {
    // Used once, in case the server only wants that.
    let mut password = Some(link.known().password).filter(|p| !p.is_empty());
    for _ in 0..3 {
        let start = handle.authenticate_keyboard_interactive_start(user, None);
        let mut reply = start.await.map_err(error)?;
        loop {
            let (name, instructions, prompts) = match reply {
                Reply::Success => {
                    progress.inside = true;
                    return Ok(());
                }
                Reply::Failure { .. } => break,
                Reply::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => (name, instructions, prompts),
            };
            let values = if prompts.is_empty() {
                Vec::new()
            } else if prompts.len() == 1
                && prompts[0].prompt.to_lowercase().contains("password")
                && let Some(password) = password.take()
            {
                vec![password]
            } else {
                let title = if name.is_empty() {
                    link.profile.title()
                } else {
                    name
                };
                let question = Question {
                    title,
                    text: instructions,
                    fields: prompts
                        .iter()
                        .map(|prompt| Field {
                            label: prompt.prompt.trim().trim_end_matches(':').to_owned(),
                            secret: !prompt.echo,
                        })
                        .collect(),
                    choices: vec!["OK".to_owned()],
                    warning: false,
                };
                let answer = tokio::task::block_in_place(|| (link.asker)(question));
                answer.ok_or_else(cancelled)?.values
            };
            let next = handle.authenticate_keyboard_interactive_respond(values);
            reply = next.await.map_err(error)?;
        }
    }
    Ok(())
}

/// A port of this computer that leads to the other side.
#[derive(Clone, Debug, PartialEq)]
pub struct Forward {
    at: String,
    port: u16,
    /// Without one, programs choose it, as with a SOCKS proxy.
    to: Option<(String, u16)>,
}

impl std::fmt::Display for Forward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{} to ", self.at, self.port)?;
        match &self.to {
            Some((host, port)) => write!(f, "{host}:{port}"),
            None => write!(f, "any address (SOCKS)"),
        }
    }
}

/// Reads lines such as `8080:localhost:80`, `0.0.0.0:8080:localhost:80`, and
/// `socks 1080`.
pub fn forwards(text: &str) -> Result<Vec<Forward>, &'static str> {
    const WRONG: &str = "A forwarded port looks like 8080:localhost:80 or socks 1080.";
    let port = |text: &str| {
        text.trim()
            .parse()
            .ok()
            .filter(|port| *port != 0)
            .ok_or(WRONG)
    };
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines
        .map(|line| {
            if let Some(rest) = line.strip_prefix("socks ") {
                let (at, last) = rest.rsplit_once(':').unwrap_or(("127.0.0.1", rest));
                return Ok(Forward {
                    at: at.trim().to_owned(),
                    port: port(last)?,
                    to: None,
                });
            }
            let parts: Vec<_> = line.split(':').map(str::trim).collect();
            let (at, parts) = match &parts[..] {
                [at, rest @ ..] if rest.len() == 3 => (*at, rest),
                rest => ("127.0.0.1", rest),
            };
            match parts {
                [from, host, to] if !host.is_empty() && !at.is_empty() => Ok(Forward {
                    at: at.to_owned(),
                    port: port(from)?,
                    to: Some(((*host).to_owned(), port(to)?)),
                }),
                _ => Err(WRONG),
            }
        })
        .collect()
}

async fn listen(listener: TcpListener, forward: Forward, connection: Weak<Connection>) {
    while let Ok((mut stream, from)) = listener.accept().await {
        let connection = Weak::clone(&connection);
        let to = forward.to.clone();
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            let socks = to.is_none();
            let to = match to {
                Some(to) => to,
                None => timeout(WAIT, asked_address(&mut stream)).await.ok()?.ok()?,
            };
            let connection = connection.upgrade()?;
            let (from, port) = (from.ip().to_string(), from.port());
            let opened = connection
                .handle
                .channel_open_direct_tcpip(to.0, to.1.into(), from, port.into())
                .await;
            // The channel does not keep the connection open.
            drop(connection);
            if socks {
                // Whether it worked, and an address that nobody looks at.
                let reply = [5, u8::from(opened.is_err()), 0, 1, 0, 0, 0, 0, 0, 0];
                stream.write_all(&reply).await.ok()?;
            }
            let mut channel = opened.ok()?.into_stream();
            tokio::io::copy_bidirectional(&mut stream, &mut channel)
                .await
                .ok()
        });
    }
}

/// Reads what a program wants from a SOCKS 5 proxy.
async fn asked_address(stream: &mut TcpStream) -> io::Result<(String, u16)> {
    let wrong = || io::Error::from(io::ErrorKind::InvalidData);
    let [version, methods] = read(stream).await?;
    if version != 5 {
        return Err(wrong());
    }
    stream.read_exact(&mut vec![0; methods.into()]).await?;
    // Without a password: only this computer can connect.
    stream.write_all(&[5, 0]).await?;
    let [_, command, _, kind] = read(stream).await?;
    if command != 1 {
        stream.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(wrong());
    }
    let host = match kind {
        1 => std::net::Ipv4Addr::from(read::<4>(stream).await?).to_string(),
        4 => std::net::Ipv6Addr::from(read::<16>(stream).await?).to_string(),
        3 => {
            let [length] = read(stream).await?;
            let mut name = vec![0; length.into()];
            stream.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| wrong())?
        }
        _ => return Err(wrong()),
    };
    Ok((host, u16::from_be_bytes(read(stream).await?)))
}

async fn read<const N: usize>(stream: &mut TcpStream) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_forwards() {
        let read =
            |text| forwards(text).map(|f| f.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(read("\n").unwrap(), [""; 0]);
        assert_eq!(
            read("8080:localhost:80\n 0.0.0.0:81:db:5432\nsocks 1080").unwrap(),
            [
                "127.0.0.1:8080 to localhost:80",
                "0.0.0.0:81 to db:5432",
                "127.0.0.1:1080 to any address (SOCKS)"
            ]
        );
        for bad in ["80", "a:b:c", "1:host", "0:host:1", "socks x"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
