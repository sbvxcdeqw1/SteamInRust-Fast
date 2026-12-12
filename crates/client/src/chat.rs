//! Chat beyond plain messages, with the services Steam's own chat uses:
//! reactions, reports, your emoticons/stickers/effects, pictures, your trade
//! link, and making, joining and leaving group chats.

use crate::ChatTarget;
use crate::market::Web;
use model::{Emoticons, OwnedEmote, Reaction, SteamId};
use net::Connection;
use proto::*;

const INDIVIDUAL: u64 = 76561197960265728;
const COMMUNITY: &str = "https://steamcommunity.com";

/// Steam's reaction type: 1 an emoticon, 2 a sticker.
fn reaction_type(sticker: bool) -> i32 {
    if sticker { 2 } else { 1 }
}

/// Add or take back a reaction. Answers whether Steam took it.
pub async fn react(conn: &Connection, to: ChatTarget, time: u32, ordinal: u32, reaction: &str, sticker: bool, add: bool) -> Result<(), String> {
    match to {
        ChatTarget::Friend(friend) => {
            let _: CFriendMessagesUpdateMessageReactionResponse = conn
                .call(
                    "FriendMessages.UpdateMessageReaction#1",
                    &CFriendMessagesUpdateMessageReactionRequest {
                        steamid: Some(friend),
                        server_timestamp: Some(time),
                        ordinal: Some(ordinal),
                        reaction_type: Some(reaction_type(sticker)),
                        reaction: Some(reaction.to_string()),
                        is_add: Some(add),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        ChatTarget::Group { group, room } => {
            let _: CChatRoomUpdateMessageReactionResponse = conn
                .call(
                    "ChatRoom.UpdateMessageReaction#1",
                    &CChatRoomUpdateMessageReactionRequest {
                        chat_group_id: Some(group),
                        chat_id: Some(room),
                        server_timestamp: Some(time),
                        ordinal: Some(ordinal),
                        reaction_type: Some(reaction_type(sticker)),
                        reaction: Some(reaction.to_string()),
                        is_add: Some(add),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Report a message to Steam's moderators. `reason` is Steam's
/// EContentReportReason.
#[allow(clippy::too_many_arguments)]
pub async fn report(conn: &Connection, me: SteamId, to: ChatTarget, from: SteamId, time: u32, ordinal: u32, reason: i32, text: &str, language: &str) -> Result<(), String> {
    match to {
        ChatTarget::Friend(friend) => {
            let _: CFriendMessagesReportMessageResponse = conn
                .call(
                    "FriendMessages.ReportMessage#1",
                    &CFriendMessagesReportMessageRequest {
                        steamid_from: Some(from),
                        steamid_to: Some(if from == friend { me } else { friend }),
                        timestamp: Some(time),
                        ordinal: Some(ordinal),
                        report_reason: Some(reason),
                        report_text: Some(text.to_string()),
                        language: Some(language.to_string()),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        ChatTarget::Group { group, room } => {
            let _: CChatRoomReportMessageResponse = conn
                .call(
                    "ChatRoom.ReportMessage#1",
                    &CChatRoomReportMessageRequest {
                        chat_group_id: Some(group),
                        chat_id: Some(room),
                        steamid_from: Some(from),
                        timestamp: Some(time),
                        ordinal: Some(ordinal),
                        report_reason: Some(reason),
                        report_text: Some(text.to_string()),
                        language: Some(language.to_string()),
                        subject_type: Some(5),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Your emoticons, stickers and effects from Steam's emoticon list, the
/// most used first.
pub fn emoticons(list: &CMsgClientEmoticonList) -> Emoticons {
    let mut e = Emoticons {
        emoticons: list.emoticons.iter().map(|x| OwnedEmote { name: x.name().trim_matches([':', 'ː']).to_string(), app_id: x.appid(), last_used: x.time_last_used(), use_count: x.use_count() }).collect(),
        stickers: list.stickers.iter().map(|x| OwnedEmote { name: x.name().to_string(), app_id: x.appid(), last_used: x.time_last_used(), use_count: x.use_count() }).collect(),
        effects: list.effects.iter().map(|x| OwnedEmote { name: x.name().to_string(), app_id: x.appid(), ..Default::default() }).collect(),
    };
    for l in [&mut e.emoticons, &mut e.stickers] {
        l.retain(|x| !x.name.is_empty());
        l.sort_by(|a, b| b.use_count.cmp(&a.use_count).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    }
    e.effects.retain(|x| !x.name.is_empty());
    e
}

/// Reactions on a one-to-one message (who reacted, by account id).
pub fn friend_reactions(list: &[c_friend_messages_get_recent_messages_response::friend_message::MessageReaction], me: SteamId) -> Vec<Reaction> {
    let mine = (me & 0xFFFF_FFFF) as u32;
    list.iter()
        .filter(|r| !r.reaction().is_empty() && !r.reactors.is_empty())
        .map(|r| Reaction { name: r.reaction().to_string(), sticker: r.reaction_type() as i32 == 2, count: r.reactors.len() as u32, mine: r.reactors.contains(&mine) })
        .collect()
}

/// Reactions on a group chat message.
pub fn group_reactions(list: &[c_chat_room_get_message_history_response::chat_message::MessageReaction]) -> Vec<Reaction> {
    list.iter()
        .filter(|r| !r.reaction().is_empty() && r.num_reactors() > 0)
        .map(|r| Reaction { name: r.reaction().to_string(), sticker: r.reaction_type() as i32 == 2, count: r.num_reactors(), mine: r.has_user_reacted() })
        .collect()
}

/// Your trade offer link (`new` makes a new one, which stops the old one
/// working).
pub async fn trade_link(conn: &Connection, me: SteamId, new: bool) -> Result<String, String> {
    let r: CEconGetTradeOfferAccessTokenResponse =
        conn.call("Econ.GetTradeOfferAccessToken#1", &CEconGetTradeOfferAccessTokenRequest { generate_new_token: Some(new) }).await.map_err(|e| e.to_string())?;
    let token = r.trade_offer_access_token();
    if token.is_empty() {
        return Err("Steam didn't give a trade link".into());
    }
    Ok(format!("{COMMUNITY}/tradeoffer/new/?partner={}&token={token}", me.saturating_sub(INDIVIDUAL)))
}

/// A new group chat. With a `partner`, it's the one-to-one chat with them
/// grown into a group (Steam's "invite a friend to this chat"); `name` empty
/// makes an unnamed one. Answers its id.
pub async fn create_group(conn: &Connection, name: &str, partner: Option<SteamId>, invitees: &[SteamId]) -> Result<u64, String> {
    let req = CChatRoomCreateChatRoomGroupRequest {
        steamid_partner: partner,
        steamid_invited: partner.and(invitees.first().copied()),
        name: Some(name.to_string()),
        steamid_invitees: if partner.is_some() { invitees.iter().skip(1).copied().collect() } else { invitees.to_vec() },
        ..Default::default()
    };
    let r: CChatRoomCreateChatRoomGroupResponse = conn.call("ChatRoom.CreateChatRoomGroup#1", &req).await.map_err(|e| e.to_string())?;
    Ok(r.chat_group_id())
}

pub async fn invite(conn: &Connection, group: u64, friend: SteamId) -> Result<(), String> {
    let _: CChatRoomInviteFriendToChatRoomGroupResponse = conn
        .call("ChatRoom.InviteFriendToChatRoomGroup#1", &CChatRoomInviteFriendToChatRoomGroupRequest { chat_group_id: Some(group), steamid: Some(friend), ..Default::default() })
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn leave(conn: &Connection, group: u64) -> Result<(), String> {
    let _: CChatRoomLeaveChatRoomGroupResponse =
        conn.call("ChatRoom.LeaveChatRoomGroup#1", &CChatRoomLeaveChatRoomGroupRequest { chat_group_id: Some(group) }).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// What a picture is, for the upload.
fn mime(bytes: &[u8]) -> Option<&'static str> {
    Some(match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        image::ImageFormat::WebP => "image/webp",
        _ => return None,
    })
}

#[derive(serde::Deserialize)]
struct UploadTicket {
    timestamp: serde_json::Value,
    hmac: String,
    result: UploadSlot,
}

#[derive(serde::Deserialize)]
struct UploadSlot {
    ugcid: serde_json::Value,
    url_host: String,
    url_path: String,
    use_https: serde_json::Value,
    request_headers: Vec<UploadHeader>,
}

#[derive(serde::Deserialize)]
struct UploadHeader {
    name: String,
    value: String,
}

fn upload_field(value: &serde_json::Value) -> Result<String, String> {
    match value {
        serde_json::Value::String(value) if !value.is_empty() => Ok(value.clone()),
        serde_json::Value::Number(value) if value.is_u64() => Ok(value.to_string()),
        _ => Err("Steam returned an invalid upload identifier".into()),
    }
}

async fn upload_answer(response: reqwest::Response, stage: &str) -> Result<serde_json::Value, String> {
    let status = response.status();
    let body = response.bytes().await.map_err(|e| format!("{stage}: {e}"))?;
    let parsed = serde_json::from_slice::<serde_json::Value>(&body);
    let code = parsed.as_ref().ok().and_then(|v| v.get("success"));
    let rejected = code.is_some_and(|c| c != true && c != 1 && c != "1");
    if !status.is_success() || rejected {
        let detail = parsed.as_ref().ok().and_then(|v| v["message"].as_str());
        return Err(match detail {
            Some(message) => format!("{stage}: {message}"),
            None if rejected => format!("{stage}: Steam rejected the upload ({})", code.unwrap()),
            None => format!("{stage}: HTTP {status}"),
        });
    }
    if body.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    parsed.map_err(|e| format!("{stage}: invalid Steam response ({e})"))
}

/// Commit the upload to the destination chat. Steam sends the image message
/// and delivers the normal chat notification to both clients.
pub async fn upload_image(web: &Web, to: ChatTarget, bytes: Vec<u8>, file_name: &str) -> Result<(), String> {
    use reqwest::multipart::Form;
    use sha1::Digest;

    let mime = mime(&bytes).ok_or("That file isn't a picture Steam's chat takes (PNG, JPEG, GIF or WebP)")?;
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .and_then(|reader| reader.into_dimensions().map_err(std::io::Error::other))
        .map_err(|e| format!("Couldn't read the picture: {e}"))?;
    let sha = format!("{:x}", sha1::Sha1::digest(&bytes));
    let form = || Form::new()
        .text("sessionid", web.session_id.clone())
        .text("l", "english")
        .text("file_name", file_name.to_owned())
        .text("file_sha", sha.clone())
        .text("file_image_width", width.to_string())
        .text("file_image_height", height.to_string())
        .text("file_type", mime);

    let stage = "Couldn't start the Steam upload";
    let response = web.http
        .post(format!("{COMMUNITY}/chat/beginfileupload/?l=english"))
        .multipart(form().text("file_size", bytes.len().to_string()))
        .send().await.map_err(|e| format!("{stage}: {e}"))?;
    let ticket: UploadTicket = serde_json::from_value(upload_answer(response, stage).await?)
        .map_err(|e| format!("{stage}: invalid upload ticket ({e})"))?;
    let timestamp = upload_field(&ticket.timestamp)?;
    let ugcid = upload_field(&ticket.result.ugcid)?;
    let slot = ticket.result;
    if slot.use_https != true && slot.use_https != 1 && slot.use_https != "1" {
        return Err("Steam didn't provide an HTTPS upload address".into());
    }
    let url = reqwest::Url::parse(&format!("https://{}{}", slot.url_host, slot.url_path))
        .map_err(|_| "Steam provided an invalid upload address")?;
    if !url.username().is_empty() || url.password().is_some() || !slot.url_path.starts_with('/') {
        return Err("Steam provided an invalid upload address".into());
    }
    let upload_http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(90))
        .build().map_err(|e| e.to_string())?;
    let mut put = upload_http.put(url).body(bytes);
    for header in slot.request_headers {
        if !header.name.eq_ignore_ascii_case("content-length") {
            put = put.header(header.name, header.value);
        }
    }
    let uploaded = put.send().await;
    let success = uploaded.as_ref().is_ok_and(|r| r.status().is_success());
    let commit = form()
        .text("success", if success { "1" } else { "0" })
        .text("ugcid", ugcid)
        .text("timestamp", timestamp)
        .text("hmac", ticket.hmac)
        .text("spoiler", "0");
    let commit = match to {
        ChatTarget::Friend(friend) => commit.text("friend_steamid", friend.to_string()),
        ChatTarget::Group { group, room } => commit.text("chat_group_id", group.to_string()).text("chat_id", room.to_string()),
    };
    let confirmed = web.http.post(format!("{COMMUNITY}/chat/commitfileupload/"))
        .multipart(commit).send().await;
    let uploaded = uploaded.map_err(|e| format!("Couldn't upload the picture to Steam: {}", e.without_url()))?;
    if !success {
        return Err(format!("Couldn't upload the picture to Steam: HTTP {}", uploaded.status()));
    }
    let stage = "Couldn't confirm the Steam upload";
    upload_answer(confirmed.map_err(|e| format!("{stage}: {e}"))?, stage).await?;
    Ok(())
}

/// Your newest screenshot (Steam keeps them in
/// `userdata/<account>/760/remote/<game>/screenshots`).
pub fn newest_screenshot(steam_root: &std::path::Path, me: SteamId) -> Option<std::path::PathBuf> {
    recent_screenshots(steam_root, me, 1).into_iter().next()
}

/// Your latest Steam screenshots, newest first, at most `n`.
pub fn recent_screenshots(steam_root: &std::path::Path, me: SteamId, n: usize) -> Vec<std::path::PathBuf> {
    let base = steam_root.join("userdata").join((me & 0xFFFF_FFFF).to_string()).join("760").join("remote");
    let mut all: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let Ok(games) = std::fs::read_dir(base) else { return Vec::new() };
    for game in games.flatten() {
        let Ok(files) = std::fs::read_dir(game.path().join("screenshots")) else { continue };
        for f in files.flatten() {
            let p = f.path();
            if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("png")) {
                continue;
            }
            let Ok(t) = f.metadata().and_then(|m| m.modified()) else { continue };
            all.push((t, p));
        }
    }
    all.sort_by(|a, b| b.0.cmp(&a.0));
    all.into_iter().take(n).map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoticon_list_most_used_first() {
        use c_msg_client_emoticon_list::{Effect, Emoticon, Sticker};
        let list = CMsgClientEmoticonList {
            emoticons: vec![
                Emoticon { name: Some(":steamsad:".into()), use_count: Some(1), appid: Some(753), ..Default::default() },
                Emoticon { name: Some(":steamhappy:".into()), use_count: Some(9), ..Default::default() },
            ],
            stickers: vec![Sticker { name: Some("Sticker_Hi".into()), ..Default::default() }],
            effects: vec![Effect { name: Some("confetti".into()), infinite_use: Some(true), ..Default::default() }],
        };
        let e = emoticons(&list);
        assert_eq!(e.emoticons.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["steamhappy", "steamsad"]);
        assert_eq!(e.emoticons[1].app_id, 753);
        assert_eq!(e.stickers[0].name, "Sticker_Hi");
        assert_eq!(e.effects[0].name, "confetti");
    }

    #[test]
    fn reactions_from_history() {
        use c_friend_messages_get_recent_messages_response::friend_message::MessageReaction;
        let me = INDIVIDUAL + 5;
        let r = friend_reactions(&[MessageReaction { reaction_type: Some(1), reaction: Some("steamhappy".into()), reactors: vec![5, 9] }, MessageReaction { reaction_type: Some(2), reaction: Some("x".into()), reactors: vec![] }], me);
        assert_eq!(r, vec![Reaction { name: "steamhappy".into(), sticker: false, count: 2, mine: true }]);
    }

    #[test]
    fn upload_ticket_uses_top_level_commit_fields() {
        let ticket: UploadTicket = serde_json::from_str(r#"{
            "timestamp": 1700000000,
            "hmac": "test-signature",
            "result": {
                "ugcid": "1234567890123456789",
                "url_host": "example.com",
                "url_path": "/picture",
                "use_https": true,
                "request_headers": [{"name": "content-type", "value": "image/png"}]
            }
        }"#).unwrap();
        assert_eq!(upload_field(&ticket.timestamp).unwrap(), "1700000000");
        assert_eq!(ticket.hmac, "test-signature");
        assert_eq!(upload_field(&ticket.result.ugcid).unwrap(), "1234567890123456789");
        assert_eq!(ticket.result.request_headers[0].value, "image/png");
    }
}
