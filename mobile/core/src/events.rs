// The device socket pushes team updates. Dropping the receiver ends this login's listener.
use futures_util::StreamExt;
use serde_json::Value;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout, Duration},
};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
pub fn listen(base: &str, token: &str) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(64);
    let url = format!("{}/ws/device", base.replacen("https://", "wss://", 1));
    let token = token.to_owned();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async {
 tokio::select!{
 _=tx.closed()=>(),
 _=async{
 loop{
 let Ok(mut req)=url.as_str().into_client_request() else{return};
 let Ok(auth)=format!("Bearer {token}").parse() else{return};
 req.headers_mut().insert("Authorization",auth);
 if let Ok(Ok((mut socket,_)))=timeout(Duration::from_secs(20),tokio_tungstenite::connect_async(req)).await{
 while let Ok(Some(Ok(msg)))=timeout(Duration::from_secs(90),socket.next()).await{
 match msg{
 Message::Text(t)=>{
 let Ok(event)=serde_json::from_str::<Value>(&t) else{continue};
 if event["type"]=="teams.changed"{
 let _=tx.try_send(event["body"].as_str().unwrap_or_default().to_owned());
 } else if event["type"]=="presets.changed"||event["type"]=="me.changed"{
 // the agents this user may use (or what they may pick) changed: an empty note makes the app read them again
 let _=tx.try_send(String::new());
 }
 },
 Message::Close(_)=>break,_=>()
 }
 }
 }
 sleep(Duration::from_secs(8)).await;
 }
 }=>()
 }
 });
    });
    rx
}
