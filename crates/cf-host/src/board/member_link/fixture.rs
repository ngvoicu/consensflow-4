//! Only the member run is assembled here. Pane, child processes, peer credentials, IPC,
//! grant lookup, task state and the board turn are real.
pub(crate) use super::{LinkLoss as Loss, LinkState as State};
use crate::board::{tests::*, *};
use cf_base::time::ManualClock;

pub(crate) struct Team {
    pub rt: Arc<BoardRuntime>,
    pub project: Project,
}

pub(crate) struct Pane {
    pub(in crate::board) key: PaneKey,
    pub handle: Arc<PaneHandle>,
    pub pass: String,
    pub role: MemberRole,
    gen: i64,
}

impl Team {
    pub fn new(tmp: &Path) -> Self {
        let rt = make_runtime_with(tmp, Arc::new(ManualClock::at(10_000)), Vec::new());
        Self::with_runtime(tmp, rt)
    }

    pub(in crate::board) fn with_runtime(tmp: &Path, rt: Arc<BoardRuntime>) -> Self {
        let project = project_with_chief(&rt, tmp, "fixture");
        Self { rt, project }
    }

    /// A terminal of `name`, its project's Chief or a member added to its team.
    pub fn spawn(&self, name: &str, role: MemberRole) -> Pane {
        let there = self.rt.board.ledger().member_by_name(self.project.id, name).unwrap();
        let member = there.unwrap_or_else(|| member_on(&self.rt, &self.project, name, role, "mock", None));
        let key =
            if member.standing() { PaneKey::own(member.id) } else { routed_task_on(&self.rt, &self.project, &member) };
        self.launch_with_note(key, role)
    }

    pub(in crate::board) fn sibling(&self, pane: &Pane) -> Pane {
        let member = self.rt.board.ledger().member(pane.key.member).unwrap().unwrap();
        self.launch_with_note(routed_task_on(&self.rt, &self.project, &member), pane.role)
    }

    fn launch_with_note(&self, key: PaneKey, role: MemberRole) -> Pane {
        let ledger = self.rt.board.ledger();
        ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: self.project.id,
                    to: Party::Member(key.member),
                    from: Party::Person,
                    task_id: key.task,
                    kind: cf_proto::MessageKind::Note,
                    body: "read me",
                    reply_to: None,
                    subject_member_id: None,
                },
                1,
            )
            .unwrap();
        self.launch(key, role, 1)
    }

    pub fn restart(&self, pane: &Pane) -> Pane {
        self.revoke(pane);
        self.launch(pane.key, pane.role, pane.gen + 1)
    }

    fn launch(&self, key: PaneKey, role: MemberRole, gen: i64) -> Pane {
        let mut cfg = PaneConfig::new("/bin/sh", self.project.dir.clone()).with_env(self.rt.env());
        cfg.args = vec![
            "-c".into(),
            r#"while read -r line; do if [ "$line" = child ]; then "$0" --exact server::tests::socket_peer & fi; done; wait"#
                .into(),
            std::env::current_exe().unwrap().to_string_lossy().into_owned(),
        ];
        cfg.env.push(("BC05_FIXTURE".into(), "yes".into()));
        let pane_id = self.rt.panes.spawn(cfg).unwrap();
        let handle = self.rt.panes.get(&pane_id).unwrap();
        let pass = format!("rg-{}", uuid::Uuid::new_v4());
        self.rt.board.ledger().run_grant_issue(&pass, key.member, key.task, gen, 1).unwrap();
        self.rt.programs().known.push(MemberProgram {
            member_id: key.member,
            pane_id,
            program: handle.program().unwrap(),
            identity: None,
        });
        let pane = Pane { key, handle, pass, role, gen };
        self.install(&pane);
        pane
    }

    pub fn install(&self, pane: &Pane) {
        let mut live =
            dummy_live_pane(pane.handle.pane_id(), &pane.pass, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        live.supports_mcp = true;
        live.session_slot = Some((pane.key.task, "mock".to_owned()));
        live.briefed = false;
        live.link = Some(MemberLink::pending(pane.gen, pane.role, self.rt.wall_now()));
        self.rt.slots().entry(pane.key).or_default().live = Some(live);
    }

    pub fn uninstall(&self, pane: &Pane) {
        self.rt.slots().get_mut(&pane.key).unwrap().live = None;
    }

    pub fn revoke(&self, pane: &Pane) {
        self.rt.board.ledger().run_grant_revoke_token(&pane.pass, 2).unwrap();
    }

    pub fn change_role(&self, pane: &Pane) {
        self.rt.board.ledger().member_set_roles(pane.key.member, &[MemberRole::Reviewer]).unwrap();
    }

    pub fn opt_out(&self, pane: &Pane) {
        self.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().link = None;
    }

    pub fn unassign(&self, pane: &Pane) {
        self.rt.board.ledger().task_set_assignee(pane.key.task.unwrap(), None, 2).unwrap();
    }

    pub fn wrong_generation(&self, pane: &Pane) {
        self.rt.slots().get_mut(&pane.key).unwrap().live.as_mut().unwrap().link.as_mut().unwrap().run_gen += 1;
    }

    pub fn share_root(&self, pane: &Pane, other: &Pane) {
        let mut programs = self.rt.programs();
        programs.known.iter_mut().find(|p| p.pane_id == pane.handle.pane_id()).unwrap().program =
            other.handle.program().unwrap();
    }

    /// Simulate the launcher getting no root from pane.program() while the pane is live.
    pub fn unknown_root(&self, pane: &Pane) {
        let id = pane.handle.pane_id();
        let mut programs = self.rt.programs();
        programs.known.retain(|p| p.pane_id != id);
        programs.unknown.push((pane.key.member, id.to_owned()));
        drop(programs);
        assert!(self.rt.pane_program(id).is_none());
        assert!(self.rt.member_programs().1);
    }

    pub fn state(&self, pane: &Pane) -> (State, Option<u64>) {
        let slots = self.rt.slots();
        let live = slots[&pane.key].live.as_ref().unwrap();
        let link = live.link.as_ref().unwrap();
        assert!(!format!("{link:?}").contains(&pane.pass));
        (link.state, link.conn.as_ref().map(|c| c.id))
    }

    pub fn untouched(&self, pane: &Pane) {
        let ledger = self.rt.board.ledger();
        let key = pane.key;
        let base = key.task.map_or_else(|| format!("m:{}", key.member), |id| format!("m:{}:t:{id}", key.member));
        let project_scope = cf_ledger::project_incarnation_receipt_scope(&self.project, &base);
        assert!(ledger.operation_receipt_get(&base, "fixture-op").unwrap().is_none());
        assert!(ledger.operation_receipt_get(&project_scope, "fixture-op").unwrap().is_none());
        assert_eq!(ledger.unread_for_member(key.member).unwrap().len(), 1);
        assert!(ledger.turn_under_way(key.member).unwrap().is_none());
        assert!(ledger.conversation_of(key.member, key.task).unwrap().is_none());
        let slots = self.rt.slots();
        let live = slots[&pane.key].live.as_ref().unwrap();
        assert!(!live.has_read && !live.session_used && !live.briefed);
        assert!(live.submitted_after.is_none() && live.to_keep.is_none() && live.brief_revision == 0);
        assert!(live.read_this_turn.is_none() && live.early_read.is_none() && live.took_up.is_none());
        assert!(live.turn_began_ms.is_none() && !live.quota_recover_now);
        assert!(!live.quota_recover_on_unread && live.healthy_turns == 0);
        // These runs never reserve a first delivery. Only Ready (even before a later EOF)
        // retires that permission. It must never count as a submission or read.
        let proven = live.link.as_ref().is_some_and(|link| link.conn.is_some());
        assert_eq!(live.first, if proven { FirstAttempt::NotNeeded } else { FirstAttempt::Unused });
    }

    pub fn read(&self, pane: &Pane) {
        let ledger = self.rt.board.ledger();
        let key = pane.key;
        assert!(ledger.unread_for_member(key.member).unwrap().is_empty());
        assert!(ledger.turn_under_way(key.member).unwrap().is_some());
        assert_eq!(ledger.conversation_of(key.member, key.task).unwrap().unwrap().1, "fixture-session");
        let slots = self.rt.slots();
        let live = slots[&key].live.as_ref().unwrap();
        assert!(live.has_read && live.session_used && live.briefed);
    }

    /// The shell itself stands in for its child in dispatch tests. IPC tests
    /// take the PID of a separate socket_peer from the connected socket.
    pub(in crate::board) fn ready(&self, pane: &Pane) -> (BoundMember, LinkConn) {
        let conn = LinkConn::new();
        let pid = pane.handle.program().unwrap().pid;
        let scope = self.rt.bind_member(pid, conn.clone(), Some(pane.pass.clone()), Some(pane.role), None).unwrap();
        self.rt.ready_member(&scope).unwrap();
        (scope, conn)
    }

    pub fn hold_turn(&self) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
        let rt = self.rt.clone();
        let (entered, held) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let task = tokio::task::spawn_blocking(move || {
            let _guard = rt.turn.lock().unwrap();
            entered.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
        });
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        (release, task)
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        for pane in self.rt.panes.list() {
            let ended = self.rt.panes.kill_and_wait(&pane.pane_id);
            if !std::thread::panicking() {
                assert_eq!(ended, Some(true));
            }
        }
    }
}
