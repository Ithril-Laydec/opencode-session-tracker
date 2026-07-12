use session_reconciler::{
    actor::Command,
    service::{command_channel, QueueResult, ReconciliationSchedule, ACTOR_QUEUE_CAPACITY},
};

#[test]
fn bounded_actor_queue_drops_publishers_but_rejects_requests_when_full() {
    let (sender, _receiver) = command_channel();

    for _ in 0..ACTOR_QUEUE_CAPACITY {
        assert_eq!(
            sender.submit_publisher(Command::Tick),
            QueueResult::Accepted
        );
    }

    assert_eq!(sender.submit_publisher(Command::Tick), QueueResult::Dropped);
    assert_eq!(sender.submit_request(Command::Tick), QueueResult::QueueFull);
}

#[test]
fn reconciliation_schedule_runs_full_on_start_and_after_an_overdue_resume() {
    let mut schedule = ReconciliationSchedule::new();

    assert_eq!(schedule.due(0).full, true);
    let at_one = schedule.due(1);
    assert_eq!(at_one.inventory, false);
    assert_eq!(at_one.liveness, true);
    let at_two = schedule.due(2);
    assert_eq!(at_two.inventory, true);
    assert_eq!(at_two.liveness, true);
    assert_eq!(schedule.due(5).full, true);
}
