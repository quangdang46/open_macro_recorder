use slint::ComponentHandle;

fn main() -> anyhow::Result<()> {
    let app = openrecorder_ui::MainWindow::new()?;
    app.run()?;
    Ok(())
}
