#[tokio::main(flavor = "current_thread")]
async fn main() {
    tezbar_tasks_and_planning::serve(tezbar_tasks_and_planning::todo_list::TodoList).await;
}
