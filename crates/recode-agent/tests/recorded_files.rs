//! What a turn leaves about the project's files: real turns with a scripted model that changes them, read back from the
//! recording and compared with what was there when each request went out.

use async_trait::async_trait;
use recode_agent::Agent;
use recode_core::{
    CancellationToken, EventStream, LlmError, Message, ModelCaps, ModelRequest, Provider, TakeId,
};
use recode_debugger::event::Kind;
use recode_debugger::folder;
use recode_debugger::index::{Filter, Gap, Index, Moment};
use recode_debugger::trace::Held;
use recode_llm::{MockError, MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

type Files = BTreeMap<String, String>;

struct Bench {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    store: Arc<Store>,
    provider: Arc<Watching>,
}

/// A model that looks at the project whenever it is asked something.
struct Watching {
    inner: MockProvider,
    project: PathBuf,
    found: Mutex<Vec<Files>>,
}

#[async_trait]
impl Provider for Watching {
    fn family(&self) -> &'static str {
        self.inner.family()
    }
    fn connection(&self) -> &str {
        self.inner.connection()
    }
    fn caps(&self, model: &str) -> ModelCaps {
        self.inner.caps(model)
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        self.found.lock().unwrap().push(files(&self.project));
        self.inner.stream(request, cancel).await
    }
}

fn files(root: &Path) -> Files {
    let mut found = Files::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.extend((!path.ends_with(".git")).then_some(path));
                continue;
            }
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            found.insert(name, fs::read_to_string(&path).unwrap());
        }
    }
    found
}

/// A model that does `steps` one after another, and a project in which `git` ran.
fn bench(steps: Vec<MockStep>, git: &[&[&str]]) -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let place = temp.path().canonicalize().unwrap();
    let [root, home, data] = ["project", "home", "data"].map(|name| place.join(name));
    for folder in [&root, &home, &data] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(root.join("a.txt"), "one\n").unwrap();
    fs::write(root.join("b.txt"), "two\n").unwrap();
    for args in git {
        let mut git = Command::new("git");
        let git = git
            .current_dir(&root)
            .args(["-c", "user.name=T", "-c", "user.email=t@t"]);
        assert!(
            git.args(*args).output().unwrap().status.success(),
            "{args:?}"
        );
    }
    let provider = Watching {
        inner: MockProvider::with_steps("mock", steps),
        project: root.clone(),
        found: Mutex::default(),
    };
    Bench {
        root,
        home,
        store: Arc::new(Store::open(data.join("recode.db")).unwrap()),
        provider: Arc::new(provider),
        _temp: temp,
    }
}

impl Bench {
    async fn agent(&self) -> (Agent, TakeId) {
        let mut agent = Agent::new(self.provider.clone(), "mock", &self.root, &self.home).unwrap();
        agent.set_recording(true);
        let take = agent.attach_store(self.store.clone(), None).await.unwrap();
        (agent, take)
    }

    /// The moments right before each request.
    fn moments(&self, take: &TakeId) -> (Index, Vec<Moment>) {
        let mut index = Index::open(&folder(&self.store, take).unwrap(), take).unwrap();
        while index.catch_up(&self.store).unwrap().is_behind {}
        let requests = Filter {
            kinds: vec![Kind::Request],
            ..Filter::default()
        };
        let requests = index.list(&requests, 0, 1_000).unwrap().events;
        let moments = requests
            .iter()
            .map(|request| index.moment(request.id).unwrap().unwrap());
        let moments = moments.collect();
        (index, moments)
    }

    /// The project at `moment`, as the recording and Git's objects have it.
    fn put_together(&self, index: &Index, moment: &Moment) -> Files {
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&self.root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let mut made = Files::new();
        for (folder, tree) in &moment.trees {
            for name in git(&["ls-tree", "-r", "--name-only", tree]).lines() {
                let text = git(&["show", &format!("{tree}:{name}")]);
                made.insert(format!("{folder}{name}"), text);
            }
        }
        for (path, part) in &moment.files {
            let text = match &part.held {
                Held::Gone => None,
                Held::Git(id) => Some(git(&["cat-file", "blob", id])),
                held => Some(String::from_utf8(index.content(held).expect(path)).unwrap()),
            };
            made.remove(path);
            made.extend(text.map(|text| (path.clone(), text)));
        }
        made
    }

    fn is_known_at_every_request(&self, take: &TakeId) {
        let (index, moments) = self.moments(take);
        let found = self.provider.found.lock().unwrap();
        assert_eq!(moments.len(), found.len());
        for (nth, (moment, found)) in moments.iter().zip(&*found).enumerate() {
            assert_eq!(moment.gaps, [], "request {nth}");
            assert_eq!(&self.put_together(&index, moment), found, "request {nth}");
        }
    }
}

fn write(path: &str, content: &str) -> MockStep {
    MockStep::tool("write_file", json!({"path": path, "content": content}))
}

fn read(path: &str) -> MockStep {
    MockStep::tool("read_file", json!({"path": path}))
}

fn command(command: &str) -> MockStep {
    MockStep::tool("execute_command", json!({"command": command}))
}

fn working() -> Vec<MockStep> {
    let more = json!({"path": "c.txt", "content": "three\n"});
    vec![
        read("a.txt"),
        write("new/file.txt", "new\n"),
        command("printf 'by a command\\n' > a.txt; rm b.txt"),
        read("a.txt"),
        write("a.txt", "again\n").tool_call("write_file", more),
        read("c.txt"),
        command("false"),
        MockStep::text("Done."),
        read("a.txt"),
        write("a.txt", "in the next turn\n"),
        MockStep::text("Done again."),
    ]
}

const REPOSITORY: &[&[&str]] = &[&["init", "-q"], &["add", "-A"], &["commit", "-qm", "one"]];

#[tokio::test]
async fn the_project_is_known_at_every_request() {
    for git in [REPOSITORY, &[]] {
        let bench = bench(working(), git);
        let (mut agent, take) = bench.agent().await;
        agent.turn("Work on it", |_| {}).await.unwrap();
        fs::write(bench.root.join("by-hand.txt"), "the person\n").unwrap();
        agent.turn("Go on", |_| {}).await.unwrap();
        assert_eq!(files(&bench.root)["a.txt"], "in the next turn\n");
        bench.is_known_at_every_request(&take);
        assert_eq!(bench.provider.found.lock().unwrap().len(), 11);
    }
}

/// A turn that only reads says how the project was, and nothing about its calls.
#[tokio::test]
async fn a_turn_that_only_reads_says_how_the_project_was_once() {
    let bench = bench(
        vec![read("a.txt"), read("b.txt"), MockStep::text("Read.")],
        REPOSITORY,
    );
    let (mut agent, take) = bench.agent().await;
    agent.turn("Read it", |_| {}).await.unwrap();
    bench.is_known_at_every_request(&take);
    let recording = folder(&bench.store, &take)
        .unwrap()
        .join(recode_debugger::trace::FILE);
    let recording = fs::read_to_string(recording).unwrap();
    assert_eq!(recording.matches(r#""start""#).count(), 1, "{recording}");
    assert_eq!(recording.matches(r#""files":[{"#).count(), 0);
    assert_eq!(recording.matches(r#""after""#).count(), 0);
}

/// Nobody looks through a home folder, and then nobody says to know what is in it.
#[tokio::test]
async fn a_home_folder_is_not_claimed_to_be_known() {
    let steps = vec![
        read("a.txt"),
        write("a.txt", "changed\n"),
        MockStep::text("Done."),
    ];
    let bench = bench(steps, &[]);
    let mut agent = Agent::new(bench.provider.clone(), "mock", &bench.root, &bench.root).unwrap();
    agent.set_recording(true);
    let take = agent.attach_store(bench.store.clone(), None).await.unwrap();
    agent.turn("Change it", |_| {}).await.unwrap();
    assert_eq!(files(&bench.root)["a.txt"], "changed\n");
    let (index, moments) = bench.moments(&take);
    let texts: Vec<_> = moments
        .iter()
        .map(|moment| index.content(&moment.files["a.txt"].held))
        .collect();
    assert_eq!(
        texts,
        [&b"one\n"[..], b"one\n", b"changed\n"].map(|text| Some(text.to_vec()))
    );
    for moment in moments {
        assert_eq!(moment.gaps, [Gap::Folder("./".into())]);
    }
}

/// A turn that fails or is stopped says as much about the files as one that ends well.
#[tokio::test]
async fn the_files_are_known_after_a_turn_that_failed() {
    let steps = vec![
        read("a.txt"),
        write("a.txt", "changed\n"),
        MockStep::fail(MockError::code("overloaded")),
    ];
    let bench = bench(steps, REPOSITORY);
    let (mut agent, take) = bench.agent().await;
    agent.turn("Change it", |_| {}).await.unwrap_err();
    bench.is_known_at_every_request(&take);
    let (index, moments) = bench.moments(&take);
    let after = index.moment_after(moments[1].turn).unwrap();
    assert_eq!(after.gaps, []);
    let now = files(&bench.root);
    assert_eq!(now["a.txt"], "changed\n");
    assert_eq!(bench.put_together(&index, &after), now);
}

/// Messages are what they were: nothing about the files is told to the model.
#[tokio::test]
async fn the_model_is_not_told_about_any_of_it() {
    let mut sent = Vec::new();
    for on in [false, true] {
        let bench = bench(working(), REPOSITORY);
        let (mut agent, _) = bench.agent().await;
        agent.set_recording(on);
        agent.turn("Work on it", |_| {}).await.unwrap();
        let requests = bench.provider.inner.requests();
        let texts = |request: &ModelRequest| {
            request
                .messages
                .iter()
                .map(Message::text)
                .collect::<Vec<_>>()
        };
        sent.push(requests.iter().map(texts).collect::<Vec<_>>());
    }
    assert_eq!(sent[0], sent[1]);
}
