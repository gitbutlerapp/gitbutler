#[test]
fn clients_can_share_the_monitor_handle_across_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<but_filemonitor::FileMonitorHandle>();
}
