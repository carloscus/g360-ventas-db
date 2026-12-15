#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    g360_db_ventas::api::run().await
}
