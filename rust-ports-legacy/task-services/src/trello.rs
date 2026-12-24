use crate::{acknowledge, Recovery, 
    api::{web_url, Api},
    confirm, filter_matches, item_id, open_copy_actions, text, ui, validate_date, Action,
    Provider, Screen, SessionState,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub url: String,
    pub due: Option<String>,
    pub due_complete: bool,
    pub id_board: String,
    pub id_list: String,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub org: String,
    pub url: String,
    pub closed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardList {
    pub id: String,
    pub name: String,
    pub board_id: String,
    pub board_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CardDetail {
    pub card: Card,
    pub checklists: Vec<(String, Vec<(String, bool)>)>,
    pub attachments: Vec<(String, String, Option<u64>)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TrelloScreen {
    SearchCards {
        cards: Vec<Card>,
    },
    Boards {
        boards: Vec<Board>,
        include_closed: bool,
    },
    MyCards {
        cards: Vec<Card>,
    },
    BoardLists {
        boards: Vec<Board>,
        board_id: String,
        lists: Vec<BoardList>,
    },
    ListCards {
        list_id: String,
        list_name: String,
        cards: Vec<Card>,
    },
    CardDetail(CardDetail),
    CreateCard {
        boards: Vec<Board>,
        board_id: String,
        lists: Vec<BoardList>,
        list_id: String,
        members: Vec<Member>,
    },
    MoveCard {
        lists: Vec<BoardList>,
        source_list_id: String,
        cards: Vec<Card>,
        preset_card: Option<(String, String, String)>,
    },
    DeleteCard {
        lists: Vec<BoardList>,
        source_list_id: String,
        cards: Vec<Card>,
    },
}

const CARD_FIELDS: &str = "name,desc,url,due,idBoard,idList,labels,dueComplete,shortUrl";

fn parse_cards(value: &Value) -> Vec<Card> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item_id(item, "id")?;
            let url = web_url(Provider::Trello, text(item, "url"))
                .or_else(|| web_url(Provider::Trello, text(item, "shortUrl")))
                .unwrap_or_default();
            let labels = item["labels"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| {
                            let name = text(l, "name");
                            let fallback = if name.is_empty() { text(l, "color") } else { name };
                            (!fallback.is_empty()).then(|| fallback.to_owned())
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Card {
                id,
                name: text(item, "name").to_owned(),
                desc: text(item, "desc").to_owned(),
                url,
                due: item["due"].as_str().map(str::to_owned),
                due_complete: item["dueComplete"].as_bool().unwrap_or(false),
                id_board: item_id(item, "idBoard").unwrap_or_default(),
                id_list: item_id(item, "idList").unwrap_or_default(),
                labels,
            })
        })
        .take(ui::ROWS)
        .collect()
}

fn parse_boards(value: &Value) -> Vec<Board> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item_id(item, "id")?;
            let url = web_url(Provider::Trello, text(item, "shortUrl"))
                .or_else(|| web_url(Provider::Trello, text(item, "url")))
                .unwrap_or_default();
            Some(Board {
                id,
                name: text(item, "name").to_owned(),
                org: text(&item["organization"], "displayName").to_owned(),
                url,
                closed: item["closed"].as_bool().unwrap_or(false),
            })
        })
        .take(ui::ROWS)
        .collect()
}

fn parse_lists(value: &Value, board_id: &str, board_name: &str) -> Vec<BoardList> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item_id(item, "id")?;
            Some(BoardList {
                id,
                name: text(item, "name").to_owned(),
                board_id: board_id.to_owned(),
                board_name: board_name.to_owned(),
            })
        })
        .take(ui::ROWS)
        .collect()
}

fn parse_members(value: &Value) -> Vec<Member> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item_id(item, "id")?;
            let username = text(item, "username");
            let full = text(item, "fullName");
            let label = if !full.is_empty() && !username.is_empty() {
                format!("{full} (@{username})")
            } else if !username.is_empty() {
                username.to_owned()
            } else {
                full.to_owned()
            };
            Some(Member { id, label })
        })
        .take(ui::ROWS)
        .collect()
}

async fn fetch_boards(api: &Api<'_>, include_closed: bool) -> Result<Vec<Board>, String> {
    let filter = if include_closed { "all" } else { "open" };
    let val = api
        .get(
            "/1/members/me/boards",
            &[("organization", "true"), ("filter", filter)],
        )
        .await?;
    Ok(parse_boards(&val))
}

async fn fetch_board_lists(
    api: &Api<'_>,
    board_id: &str,
    board_name: &str,
) -> Result<Vec<BoardList>, String> {
    let path = format!("/1/boards/{board_id}/lists");
    let val = api.get(&path, &[]).await?;
    Ok(parse_lists(&val, board_id, board_name))
}

async fn fetch_all_lists(api: &Api<'_>) -> Result<Vec<BoardList>, String> {
    let boards = fetch_boards(api, false).await?;
    let mut flat = Vec::new();
    for board in boards.into_iter().take(10) {
        let lists = fetch_board_lists(api, &board.id, &board.name).await?;
        flat.extend(lists);
        if flat.len() >= 100 {
            flat.truncate(100);
            break;
        }
    }
    Ok(flat)
}

async fn fetch_list_cards(api: &Api<'_>, list_id: &str) -> Result<Vec<Card>, String> {
    let path = format!("/1/lists/{list_id}/cards");
    let val = api
        .get(
            &path,
            &[
                ("fields", CARD_FIELDS),
                ("members", "true"),
                ("member_fields", "fullName,username"),
            ],
        )
        .await?;
    Ok(parse_cards(&val))
}

async fn fetch_my_cards(api: &Api<'_>) -> Result<Vec<Card>, String> {
    let val = api
        .get(
            "/1/members/me/cards",
            &[
                ("fields", CARD_FIELDS),
                ("members", "true"),
                ("member_fields", "fullName,username"),
            ],
        )
        .await?;
    Ok(parse_cards(&val))
}

async fn fetch_card_detail(api: &Api<'_>, card_id: &str) -> Result<CardDetail, String> {
    let path = format!("/1/cards/{card_id}");
    let val = api
        .get(
            &path,
            &[
                ("attachments", "true"),
                ("attachment_fields", "url,name,date,bytes"),
                ("checklists", "all"),
                (
                    "fields",
                    "name,desc,url,due,dueComplete,idBoard,idList,labels,shortUrl",
                ),
            ],
        )
        .await?;
    let card = parse_cards(&Value::Array(vec![val.clone()]))
        .into_iter()
        .next()
        .ok_or_else(|| "Trello returned an invalid card.".to_string())?;
    let checklists = val["checklists"]
        .as_array()
        .map(|cls| {
            cls.iter()
                .map(|cl| {
                    let items = cl["checkItems"]
                        .as_array()
                        .map(|ci| {
                            ci.iter()
                                .map(|item| {
                                    (
                                        text(item, "name").to_owned(),
                                        text(item, "state") == "complete",
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    (text(cl, "name").to_owned(), items)
                })
                .collect()
        })
        .unwrap_or_default();
    let attachments = val["attachments"]
        .as_array()
        .map(|atts| {
            atts.iter()
                .map(|att| {
                    (
                        text(att, "name").to_owned(),
                        text(att, "url").to_owned(),
                        att["bytes"].as_u64(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CardDetail {
        card,
        checklists,
        attachments,
    })
}

pub(crate) async fn open(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    session.history.clear();
    session.query.clear();
    let screen = match session.command.as_str() {
        "searchTodos" => TrelloScreen::SearchCards { cards: Vec::new() },
        "searchBoards" => {
            let boards = fetch_boards(api, false).await?;
            TrelloScreen::Boards {
                boards,
                include_closed: false,
            }
        }
        "createTodo" => {
            let boards = fetch_boards(api, false).await?;
            let board_id = boards.first().map(|b| b.id.clone()).unwrap_or_default();
            let (lists, members) = if !board_id.is_empty() {
                let bname = boards[0].name.clone();
                let lists = fetch_board_lists(api, &board_id, &bname).await?;
                let mems = parse_members(
                    &api.get(&format!("/1/boards/{board_id}/members"), &[])
                        .await?,
                );
                (lists, mems)
            } else {
                (Vec::new(), Vec::new())
            };
            let list_id = lists.first().map(|l| l.id.clone()).unwrap_or_default();
            TrelloScreen::CreateCard {
                boards,
                board_id,
                lists,
                list_id,
                members,
            }
        }
        "index" => {
            let cards = fetch_my_cards(api).await?;
            TrelloScreen::MyCards { cards }
        }
        "listCards" => {
            let boards = fetch_boards(api, false).await?;
            let board_id = boards.first().map(|b| b.id.clone()).unwrap_or_default();
            let lists = if !board_id.is_empty() {
                fetch_board_lists(api, &board_id, &boards[0].name).await?
            } else {
                Vec::new()
            };
            TrelloScreen::BoardLists {
                boards,
                board_id,
                lists,
            }
        }
        "moveCard" => {
            let lists = fetch_all_lists(api).await?;
            let source_list_id = lists.first().map(|l| l.id.clone()).unwrap_or_default();
            let cards = if !source_list_id.is_empty() {
                fetch_list_cards(api, &source_list_id).await?
            } else {
                Vec::new()
            };
            TrelloScreen::MoveCard {
                lists,
                source_list_id,
                cards,
                preset_card: None,
            }
        }
        "deleteCard" => {
            let lists = fetch_all_lists(api).await?;
            let source_list_id = lists.first().map(|l| l.id.clone()).unwrap_or_default();
            let cards = if !source_list_id.is_empty() {
                fetch_list_cards(api, &source_list_id).await?
            } else {
                Vec::new()
            };
            TrelloScreen::DeleteCard {
                lists,
                source_list_id,
                cards,
            }
        }
        _ => return Err("Unknown Trello command.".into()),
    };
    session.screen = Screen::Trello(screen);
    Ok(render(session))
}

pub(crate) async fn search(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    let q = session.query.trim().to_owned();
    if let Screen::Trello(TrelloScreen::SearchCards { cards }) = &mut session.screen {
        if q.is_empty() {
            cards.clear();
        } else {
            let val = api
                .get(
                    "/1/search",
                    &[
                        ("query", &q),
                        ("modelTypes", "cards"),
                        ("cards_limit", "50"),
                        ("card_fields", CARD_FIELDS),
                        ("card_list", "true"),
                        ("card_members", "true"),
                        ("card_member_fields", "fullName,username"),
                    ],
                )
                .await?;
            *cards = parse_cards(&val["cards"]);
        }
    }
    Ok(render(session))
}

pub(crate) async fn refresh(api: &Api<'_>, session: &mut SessionState) -> CoreResult {
    let current = match &session.screen {
        Screen::Trello(screen) => screen.clone(),
        _ => return Ok(render(session)),
    };
    let updated = match current {
        TrelloScreen::SearchCards { .. } => return search(api, session).await,
        TrelloScreen::Boards { include_closed, .. } => TrelloScreen::Boards {
            boards: fetch_boards(api, include_closed).await?,
            include_closed,
        },
        TrelloScreen::MyCards { .. } => TrelloScreen::MyCards {
            cards: fetch_my_cards(api).await?,
        },
        TrelloScreen::BoardLists {
            boards, board_id, ..
        } => {
            let bname = boards
                .iter()
                .find(|b| b.id == board_id)
                .map(|b| b.name.clone())
                .unwrap_or_default();
            let lists = if !board_id.is_empty() {
                fetch_board_lists(api, &board_id, &bname).await?
            } else {
                Vec::new()
            };
            TrelloScreen::BoardLists {
                boards,
                board_id,
                lists,
            }
        }
        TrelloScreen::ListCards {
            list_id, list_name, ..
        } => TrelloScreen::ListCards {
            cards: fetch_list_cards(api, &list_id).await?,
            list_id,
            list_name,
        },
        TrelloScreen::MoveCard { lists, source_list_id, preset_card: None, .. } => {
            let cards = if source_list_id.is_empty() {
                Vec::new()
            } else {
                fetch_list_cards(api, &source_list_id).await?
            };
            TrelloScreen::MoveCard { lists, source_list_id, cards, preset_card: None }
        }
        TrelloScreen::DeleteCard { lists, source_list_id, .. } => {
            let cards = if source_list_id.is_empty() {
                Vec::new()
            } else {
                fetch_list_cards(api, &source_list_id).await?
            };
            TrelloScreen::DeleteCard { lists, source_list_id, cards }
        }
        TrelloScreen::CardDetail(detail) => {
            TrelloScreen::CardDetail(fetch_card_detail(api, &detail.card.id).await?)
        }
        other => other,
    };
    session.screen = Screen::Trello(updated);
    Ok(render(session))
}

pub(crate) async fn handle_action(
    ctx: &ExtensionContext,
    api: &Api<'_>,
    session: &mut SessionState,
    action: Action,
    values: &Value,
) -> CoreResult {
    match action {
        Action::TrelloOpenCard(card_id) => {
            let detail = fetch_card_detail(api, &card_id).await?;
            session.push(Screen::Trello(TrelloScreen::CardDetail(detail)));
            Ok(render(session))
        }
        Action::TrelloOpenBoardLists(board_id) => {
            let boards = match &session.screen {
                Screen::Trello(TrelloScreen::Boards { boards, .. }) => boards.clone(),
                _ => fetch_boards(api, false).await?,
            };
            let bname = boards
                .iter()
                .find(|b| b.id == board_id)
                .map(|b| b.name.clone())
                .unwrap_or_default();
            let lists = fetch_board_lists(api, &board_id, &bname).await?;
            session.push(Screen::Trello(TrelloScreen::BoardLists {
                boards,
                board_id,
                lists,
            }));
            Ok(render(session))
        }
        Action::TrelloOpenListCards { list_id, list_name } => {
            let cards = fetch_list_cards(api, &list_id).await?;
            session.push(Screen::Trello(TrelloScreen::ListCards {
                list_id,
                list_name,
                cards,
            }));
            Ok(render(session))
        }
        Action::TrelloSelectBoard => {
            let next_board = text(values, "value").to_owned();
            if !crate::id(&next_board) {
                return Err("Invalid Trello board ID.".into());
            }
            match &mut session.screen {
                Screen::Trello(TrelloScreen::BoardLists {
                    boards,
                    board_id,
                    lists,
                }) => {
                    let bname = boards
                        .iter()
                        .find(|b| b.id == next_board)
                        .map(|b| b.name.clone())
                        .unwrap_or_default();
                    *board_id = next_board;
                    *lists = fetch_board_lists(api, board_id, &bname).await?;
                }
                Screen::Trello(TrelloScreen::CreateCard {
                    boards,
                    board_id,
                    lists,
                    list_id,
                    members,
                }) => {
                    let bname = boards
                        .iter()
                        .find(|b| b.id == next_board)
                        .map(|b| b.name.clone())
                        .unwrap_or_default();
                    *board_id = next_board.clone();
                    *lists = fetch_board_lists(api, &next_board, &bname).await?;
                    *list_id = lists.first().map(|l| l.id.clone()).unwrap_or_default();
                    *members = parse_members(
                        &api.get(&format!("/1/boards/{next_board}/members"), &[])
                            .await?,
                    );
                }
                _ => return Ok(sdk::unchanged()),
            }
            Ok(render(session))
        }
        Action::TrelloToggleClosedBoards => {
            if let Screen::Trello(TrelloScreen::Boards {
                boards,
                include_closed,
            }) = &mut session.screen
            {
                *include_closed = !*include_closed;
                *boards = fetch_boards(api, *include_closed).await?;
            }
            Ok(render(session))
        }
        Action::TrelloSubmitCreateCard => {
            let name = text(values, "name").trim();
            if name.is_empty() {
                return Err("Card name is required.".into());
            }
            let list_id = text(values, "idList").trim();
            if !crate::id(list_id) {
                return Err("Choose a target list.".into());
            }
            let desc = text(values, "desc").trim();
            let due = validate_date(text(values, "due"))?;
            let member = text(values, "idMember").trim();

            let mut body = Map::new();
            body.insert("name".into(), json!(name));
            body.insert("idList".into(), json!(list_id));
            if !desc.is_empty() {
                body.insert("desc".into(), json!(desc));
            }
            if let Some(d) = due {
                body.insert("due".into(), json!(format!("{d}T12:00:00.000Z")));
            }
            if !member.is_empty() {
                if !crate::id(member) {
                    return Err("Invalid Trello member ID.".into());
                }
                body.insert("idMembers".into(), json!(member));
            }
            api.write(Method::POST, "/1/cards", Some(Value::Object(body)))
                .await?;
            Ok(ui::with_toast(render(session), "Card Created", name, true))
        }
        Action::TrelloSelectSourceList => {
            let next_list = text(values, "value").to_owned();
            match &mut session.screen {
                Screen::Trello(TrelloScreen::MoveCard {
                    lists,
                    source_list_id,
                    cards,
                    ..
                })
                | Screen::Trello(TrelloScreen::DeleteCard {
                    lists,
                    source_list_id,
                    cards,
                    ..
                }) => {
                    if !lists.iter().any(|list| list.id == next_list) {
                        return Err("Choose a displayed Trello list.".into());
                    }
                    *cards = fetch_list_cards(api, &next_list).await?;
                    *source_list_id = next_list;
                }
                _ => return Ok(sdk::unchanged()),
            }
            Ok(render(session))
        }
        Action::TrelloOpenMoveCard {
            card_id,
            board_id,
            card_name,
        } => {
            let lists = if crate::id(&board_id) {
                fetch_board_lists(api, &board_id, "").await?
            } else {
                fetch_all_lists(api).await?
            };
            let source_list_id = lists.first().map(|l| l.id.clone()).unwrap_or_default();
            session.push(Screen::Trello(TrelloScreen::MoveCard {
                lists,
                source_list_id,
                cards: Vec::new(),
                preset_card: Some((card_id, board_id, card_name)),
            }));
            Ok(render(session))
        }
        Action::TrelloSubmitMoveCard { preset_card_id } => {
            let card_id = preset_card_id
                .unwrap_or_else(|| text(values, "cardId").trim().to_owned());
            if !crate::id(&card_id) {
                return Err("Choose a card to move.".into());
            }
            let target_list_id = text(values, "targetListId").trim();
            if !crate::id(target_list_id) {
                return Err("Choose a target list.".into());
            }
            api.write(
                Method::PUT,
                &format!("/1/cards/{card_id}"),
                Some(json!({"idList": target_list_id})),
            )
            .await?;
            session.pop();
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Card Moved", "Updated list."))
        }
        Action::TrelloDeleteCard { card_id, card_name } => {
            if !crate::id(&card_id) {
                return Err("Invalid Trello card ID.".into());
            }
            if !confirm(ctx, "Delete card?", &card_name, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            api.write(Method::DELETE, &format!("/1/cards/{card_id}"), None)
                .await?;
            if matches!(session.screen, Screen::Trello(TrelloScreen::CardDetail(_))) {
                session.pop();
            }
            let view = refresh(api, session).await;
            Ok(acknowledge(session, view, Recovery::Current, "Card Deleted", &card_name))
        }
        Action::TrelloSubmitDeleteCardForm => {
            let card_id = text(values, "cardId").trim().to_owned();
            if !crate::id(&card_id) {
                return Err("Choose a card to delete.".into());
            }
            let Screen::Trello(TrelloScreen::DeleteCard { cards, .. }) = &session.screen else {
                return Err("Choose a card from the displayed list.".into());
            };
            let card = cards
                .iter()
                .find(|card| card.id == card_id)
                .ok_or("Choose a card from the displayed list.")?;
            let card_name = ui::clean(&card.name, 120);
            if !confirm(ctx, "Delete card?", &card_name, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            api.write(Method::DELETE, &format!("/1/cards/{card_id}"), None)
                .await?;
            if let Screen::Trello(TrelloScreen::DeleteCard { cards, .. }) = &mut session.screen {
                cards.retain(|c| c.id != card_id);
            }
            Ok(ui::with_toast(render(session), "Card Deleted", &card_name, true))
        }
        _ => Err("Unsupported Trello action.".into()),
    }
}

fn card_row(view: &mut ui::View, card: &Card) -> Value {
    let mut accessories = Vec::new();
    if let Some(due) = &card.due {
        let day = due.split('T').next().unwrap_or(due);
        accessories.push(ui::accessory_text(&format!("Due {day}")));
    }
    if !card.labels.is_empty() {
        accessories.push(ui::accessory_tag(&card.labels.join(", ")));
    }
    let mut actions = vec![
        (
            "View Details".to_owned(),
            Action::TrelloOpenCard(card.id.clone()),
        ),
        (
            "Move Card".to_owned(),
            Action::TrelloOpenMoveCard {
                card_id: card.id.clone(),
                board_id: card.id_board.clone(),
                card_name: card.name.clone(),
            },
        ),
        (
            "Delete Card".to_owned(),
            Action::TrelloDeleteCard {
                card_id: card.id.clone(),
                card_name: ui::clean(&card.name, 180),
            },
        ),
    ];
    actions.extend(open_copy_actions(
        Provider::Trello,
        &card.url,
        "Open on Trello Web",
        "Copy URL",
        "Card URL copied.",
    ));
    view.row_actions(&card.name, &card.desc, accessories, actions)
}

pub(crate) fn render(session: &mut SessionState) -> Value {
    let screen = match &session.screen {
        Screen::Trello(s) => s.clone(),
        _ => return Value::Null,
    };
    let can_go_back = !session.history.is_empty();
    let mut view = ui::View::new(session, can_go_back);

    let (rendered, bindings) = match screen {
        TrelloScreen::SearchCards { cards } => {
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let rows = cards.iter().map(|c| card_row(&mut view, c)).collect();
            let empty_title = if session.query.trim().is_empty() {
                "Search Trello Cards"
            } else {
                "No Cards Found"
            };
            let empty_desc = if session.query.trim().is_empty() {
                "Type keywords to search cards across your boards."
            } else {
                "Try a different search query."
            };
            view.list_with_bindings(
                "Search Cards",
                rows,
                "Search Trello cards",
                Some(&session.query),
                true,
                None,
                empty_title,
                empty_desc,
            )
        }
        TrelloScreen::Boards {
            boards,
            include_closed,
        } => {
            view.global(
                if include_closed {
                    "Open Boards Only"
                } else {
                    "Include Closed Boards"
                },
                Action::TrelloToggleClosedBoards,
            );
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let rows = boards
                .iter()
                .filter(|b| filter_matches(&session.query, &[&b.name, &b.org]))
                .map(|b| {
                    let mut actions = vec![(
                        "View Lists".to_owned(),
                        Action::TrelloOpenBoardLists(b.id.clone()),
                    )];
                    actions.extend(open_copy_actions(
                        Provider::Trello,
                        &b.url,
                        "Open on Trello Web",
                        "Copy URL",
                        "Board URL copied.",
                    ));
                    let acc = if b.closed {
                        vec![ui::accessory_tag("Closed")]
                    } else {
                        vec![]
                    };
                    view.row_actions(&b.name, &b.org, acc, actions)
                })
                .collect();
            view.list_with_bindings(
                "Search Boards",
                rows,
                "Search boards",
                Some(&session.query),
                false,
                None,
                "No Boards Found",
                "No matching boards on this account.",
            )
        }
        TrelloScreen::MyCards { cards } => {
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let rows = cards
                .iter()
                .filter(|c| filter_matches(&session.query, &[&c.name, &c.desc]))
                .map(|c| card_row(&mut view, c))
                .collect();
            view.list_with_bindings(
                "Fetch all Cards",
                rows,
                "Filter assigned cards",
                Some(&session.query),
                false,
                None,
                "No Cards Assigned",
                "No cards assigned to your Trello account.",
            )
        }
        TrelloScreen::BoardLists {
            boards,
            board_id,
            lists,
        } => {
            view.global("Refresh", Action::Refresh);
            view.global("Disconnect Account", Action::Disconnect);
            let board_opts: Vec<(String, String)> = boards
                .iter()
                .map(|b| (b.id.clone(), b.name.clone()))
                .collect();
            let accessory = if !board_opts.is_empty() {
                Some(view.search_dropdown(
                    "Board",
                    &board_id,
                    &board_opts,
                    Action::TrelloSelectBoard,
                ))
            } else {
                None
            };
            let rows = lists
                .iter()
                .filter(|l| filter_matches(&session.query, &[&l.name]))
                .map(|l| {
                    view.row(
                        &l.name,
                        &l.board_name,
                        "View Cards",
                        Action::TrelloOpenListCards {
                            list_id: l.id.clone(),
                            list_name: l.name.clone(),
                        },
                    )
                })
                .collect();
            view.list_with_bindings(
                "Fetch Cards in a List",
                rows,
                "Filter lists",
                Some(&session.query),
                false,
                accessory,
                "No Lists Found",
                "This board has no lists.",
            )
        }
        TrelloScreen::ListCards {
            list_name, cards, ..
        } => {
            view.global("Refresh", Action::Refresh);
            let rows = cards
                .iter()
                .filter(|c| filter_matches(&session.query, &[&c.name, &c.desc]))
                .map(|c| card_row(&mut view, c))
                .collect();
            view.list_with_bindings(
                &list_name,
                rows,
                "Filter cards in list",
                Some(&session.query),
                false,
                None,
                "No Cards in List",
                "This Trello list has no cards.",
            )
        }
        TrelloScreen::CardDetail(detail) => {
            let c = &detail.card;
            view.global(
                "Move Card",
                Action::TrelloOpenMoveCard {
                    card_id: c.id.clone(),
                    board_id: c.id_board.clone(),
                    card_name: c.name.clone(),
                },
            );
            view.global(
                "Delete Card",
                Action::TrelloDeleteCard {
                    card_id: c.id.clone(),
                    card_name: c.name.clone(),
                },
            );
            for (label, act) in open_copy_actions(
                Provider::Trello,
                &c.url,
                "Open on Trello Web",
                "Copy URL",
                "Card URL copied.",
            ) {
                view.global(&label, act);
            }
            let mut md = format!("# {}\n", ui::markdown(&c.name));
            if !c.desc.is_empty() {
                md.push_str(&format!("\n{}\n", ui::markdown(&c.desc)));
            }
            if !c.labels.is_empty() {
                md.push_str(&format!(
                    "\n**Labels:** {}\n",
                    ui::markdown(&c.labels.join(", "))
                ));
            }
            if let Some(due) = &c.due {
                md.push_str(&format!(
                    "**Due:** {}{}\n",
                    ui::markdown(due),
                    if c.due_complete { " (Complete)" } else { "" }
                ));
            }
            if !detail.checklists.is_empty() {
                md.push_str("\n## Checklists\n");
                for (cl_name, items) in &detail.checklists {
                    md.push_str(&format!("\n- **{}**\n", ui::markdown(cl_name)));
                    for (iname, done) in items {
                        let mark = if *done { "[x]" } else { "[ ]" };
                        md.push_str(&format!("  - {} {}\n", mark, ui::markdown(iname)));
                    }
                }
            }
            if !detail.attachments.is_empty() {
                md.push_str("\n## Attachments\n");
                for (aname, aurl, bytes) in &detail.attachments {
                    let size = bytes
                        .map(|b| format!(" ({} KB)", b / 1024))
                        .unwrap_or_default();
                    if let Some(safe) = web_url(Provider::Trello, aurl) {
                        md.push_str(&format!(
                            "- [{}]({}){}\n",
                            ui::markdown(aname),
                            safe,
                            ui::markdown(&size)
                        ));
                    } else {
                        md.push_str(&format!(
                            "- {}{}\n",
                            ui::markdown(aname),
                            ui::markdown(&size)
                        ));
                    }
                }
            }
            view.detail_markdown_bindings(&c.name, &md)
        }
        TrelloScreen::CreateCard {
            boards,
            board_id,
            lists,
            list_id,
            members,
        } => {
            view.global("Disconnect Account", Action::Disconnect);
            let board_cb = view.callback(Action::TrelloSelectBoard);
            let board_opts: Vec<(String, String)> = boards
                .iter()
                .map(|b| (b.id.clone(), b.name.clone()))
                .collect();
            let list_opts: Vec<(String, String)> = lists
                .iter()
                .map(|l| (l.id.clone(), l.name.clone()))
                .collect();
            let mut member_opts = vec![("".to_owned(), "Unassigned".to_owned())];
            member_opts.extend(members.iter().map(|m| (m.id.clone(), m.label.clone())));
            let fields = vec![
                ui::dropdown_with("idBoard", "Board", &board_id, &board_opts, Some(board_cb)),
                ui::dropdown_with("idList", "List", &list_id, &list_opts, None),
                ui::field_with(
                    "name",
                    "Card Name",
                    "Form.TextField",
                    "Enter card title",
                    true,
                    None,
                ),
                ui::field_with(
                    "desc",
                    "Description",
                    "Form.TextArea",
                    "Optional card description",
                    false,
                    None,
                ),
                ui::field_with(
                    "due",
                    "Due Date",
                    "Form.DatePicker",
                    "YYYY-MM-DD",
                    false,
                    None,
                ),
                ui::dropdown_with("idMember", "Assign To", "", &member_opts, None),
            ];
            view.form_with_bindings(
                "Create a Card",
                fields,
                "Create Card",
                Action::TrelloSubmitCreateCard,
            )
        }
        TrelloScreen::MoveCard {
            lists,
            source_list_id,
            cards,
            preset_card,
        } => {
            view.global("Disconnect Account", Action::Disconnect);
            if let Some((card_id, board_id, card_name)) = preset_card {
                let target_opts: Vec<(String, String)> = lists
                    .iter()
                    .filter(|l| board_id.is_empty() || l.board_id == board_id)
                    .map(|l| (l.id.clone(), l.name.clone()))
                    .collect();
                let first_target = target_opts
                    .first()
                    .map(|(id, _)| id.clone())
                    .unwrap_or_default();
                let fields = vec![
                    ui::description(&format!("Move card: {card_name}")),
                    ui::dropdown_with("targetListId", "Target List", &first_target, &target_opts, None),
                ];
                view.form_with_bindings(
                    "Move Card",
                    fields,
                    "Move Card",
                    Action::TrelloSubmitMoveCard {
                        preset_card_id: Some(card_id),
                    },
                )
            } else {
                let list_cb = view.callback(Action::TrelloSelectSourceList);
                let list_opts: Vec<(String, String)> = lists
                    .iter()
                    .map(|l| (l.id.clone(), format!("{} ({})", l.name, l.board_name)))
                    .collect();
                let board_id = lists
                    .iter()
                    .find(|l| l.id == source_list_id)
                    .map(|l| l.board_id.as_str())
                    .unwrap_or("");
                let target_opts: Vec<(String, String)> = lists
                    .iter()
                    .filter(|l| board_id.is_empty() || l.board_id == board_id)
                    .map(|l| (l.id.clone(), l.name.clone()))
                    .collect();
                let card_opts: Vec<(String, String)> = cards
                    .iter()
                    .map(|c| (c.id.clone(), c.name.clone()))
                    .collect();
                let first_card = card_opts.first().map(|(id, _)| id.as_str()).unwrap_or("");
                let first_target = target_opts
                    .first()
                    .map(|(id, _)| id.as_str())
                    .unwrap_or("");
                let fields = vec![
                    ui::dropdown_with(
                        "sourceListId",
                        "From List",
                        &source_list_id,
                        &list_opts,
                        Some(list_cb),
                    ),
                    ui::dropdown_with("cardId", "Card", first_card, &card_opts, None),
                    ui::dropdown_with(
                        "targetListId",
                        "Target List",
                        first_target,
                        &target_opts,
                        None,
                    ),
                ];
                view.form_with_bindings(
                    "Move Card",
                    fields,
                    "Move Card",
                    Action::TrelloSubmitMoveCard {
                        preset_card_id: None,
                    },
                )
            }
        }
        TrelloScreen::DeleteCard {
            lists,
            source_list_id,
            cards,
        } => {
            view.global("Disconnect Account", Action::Disconnect);
            let list_cb = view.callback(Action::TrelloSelectSourceList);
            let list_opts: Vec<(String, String)> = lists
                .iter()
                .map(|l| (l.id.clone(), format!("{} ({})", l.name, l.board_name)))
                .collect();
            let card_opts: Vec<(String, String)> = cards
                .iter()
                .map(|c| (c.id.clone(), c.name.clone()))
                .collect();
            let first_card = card_opts.first().map(|(id, _)| id.as_str()).unwrap_or("");
            let fields = vec![
                ui::description("Select a list, then choose a card to delete."),
                ui::dropdown_with(
                    "sourceListId",
                    "List",
                    &source_list_id,
                    &list_opts,
                    Some(list_cb),
                ),
                ui::dropdown_with("cardId", "Card", first_card, &card_opts, None),
            ];
            view.form_with_bindings(
                "Delete Card",
                fields,
                "Delete Card",
                Action::TrelloSubmitDeleteCardForm,
            )
        }
    };
    session.bindings = bindings;
    rendered
}
