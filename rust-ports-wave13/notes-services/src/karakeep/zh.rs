//! The Chinese interface. Only fixed words are translated; the user's own data and messages
//! from the server stay as they are.
use serde_json::{json, Value};

pub fn word(text: &str) -> Option<&'static str> {
    Some(match text {
        "Refresh" => "刷新",
        "Open Settings" => "打开设置",
        "Open in Browser" => "在浏览器中打开",
        "Open in Karakeep" => "在 Karakeep 中打开",
        "View Details" => "查看详情",
        "Copy Link" => "复制链接",
        "Copy Text" => "复制文本",
        "Copied" => "已复制",
        "Edit" => "编辑",
        "Add to Favorites" => "加入收藏",
        "Remove from Favorites" => "取消收藏",
        "Archive" => "归档",
        "Move Out of Archive" => "移出归档",
        "Archived" => "已归档",
        "Add to List" => "加入列表",
        "Add to This List" => "加入此列表",
        "Remove from This List" => "从此列表移除",
        "Write Summary" => "生成摘要",
        "Delete" => "删除",
        "Load More" => "加载更多",
        "Search All Bookmarks" => "搜索全部书签",
        "Search all bookmarks" => "搜索全部书签",
        "The server search did not work" => "服务器搜索失败",
        "The server found nothing either" => "服务器也没有找到结果",
        "Older bookmarks did not load" => "较早的书签未能加载",
        "Older highlights did not load" => "较早的高亮未能加载",
        "Check Local Server" => "检查本地服务器",
        "Show Bookmarks" => "查看书签",
        "Create List" => "新建列表",
        "Edit List" => "编辑列表",
        "Delete List" => "删除列表",
        "Create Tag" => "新建标签",
        "Rename Tag" => "重命名标签",
        "Delete Tag" => "删除标签",
        "View Highlight" => "查看高亮",
        "Edit Highlight" => "编辑高亮",
        "Delete Highlight" => "删除高亮",
        "View Bookmark" => "查看书签",
        "Create Backup" => "新建备份",
        "Delete Backup" => "删除备份",
        "Download" => "下载",
        "Create Bookmark" => "新建书签",
        "Create Note" => "新建笔记",
        "Create Another" => "再建一个",
        "Save Changes" => "保存更改",
        "Discard Draft" => "放弃草稿",
        "Try the Rest Again" => "重试剩余步骤",
        "Edit Bookmark" => "编辑书签",
        "Update Karakeep" => "更新 Karakeep",
        "Start Karakeep" => "启动 Karakeep",
        "Check Again" => "再次检查",
        "Open Release Notes" => "打开更新说明",
        "Bookmarks" => "书签",
        "Bookmark" => "书签",
        "Notes" => "笔记",
        "Note" => "备注",
        "Lists" => "列表",
        "List" => "列表",
        "Tags" => "标签",
        "Tag" => "标签",
        "New Tags" => "新标签",
        "Highlights" => "高亮",
        "Highlight" => "高亮",
        "Backups" => "备份",
        "My Stats" => "我的统计",
        "Favorites" => "收藏",
        "Favorite" => "收藏",
        "Always There" => "固定",
        "Your Lists" => "我的列表",
        "Found on the Server" => "服务器结果",
        "More" => "更多",
        "Link" => "链接",
        "Links" => "链接",
        "Files" => "文件",
        "File" => "文件",
        "Title" => "标题",
        "Text" => "文本",
        "Name" => "名称",
        "Icon" => "图标",
        "Description" => "描述",
        "Inside" => "上级列表",
        "Kind" => "类型",
        "Kinds" => "类型",
        "Query" => "查询",
        "Color" => "颜色",
        "Yellow" => "黄色",
        "Red" => "红色",
        "Green" => "绿色",
        "Blue" => "蓝色",
        "Manual" => "手动",
        "Smart" => "智能",
        "None" => "无",
        "All Bookmarks" => "全部书签",
        "Status" => "状态",
        "Saved" => "保存时间",
        "Not saved" => "未保存",
        "Draft" => "草稿",
        "Optional" => "可选",
        "Separate with commas" => "用逗号分隔",
        "Markdown is allowed" => "支持 Markdown",
        "One emoji" => "一个表情符号",
        "Name of the list" => "列表名称",
        "Name of the tag" => "标签名称",
        "Search bookmarks" => "搜索书签",
        "Filter lists" => "筛选列表",
        "Filter tags" => "筛选标签",
        "Filter highlights" => "筛选高亮",
        "Filter backups" => "筛选备份",
        "Choose a list" => "选择列表",
        "This did not work" => "操作未成功",
        "Set up Karakeep" => "设置 Karakeep",
        "No bookmarks here" => "没有书签",
        "Bookmarks you save appear in this list." => "保存的书签会显示在这里。",
        "No lists yet" => "还没有列表",
        "No tags yet" => "还没有标签",
        "Tags you give to bookmarks appear here." => "添加到书签的标签会显示在这里。",
        "No highlights yet" => "还没有高亮",
        "Text you mark in Karakeep's reader appears here." => "在 Karakeep 阅读器中标记的文字会显示在这里。",
        "No backups yet" => "还没有备份",
        "A backup holds your bookmarks, lists and tags." => "备份包含书签、列表和标签。",
        "In progress" => "进行中",
        "Failed" => "失败",
        "Ready" => "可用",
        "Bookmark saved" => "书签已保存",
        "Note saved" => "笔记已保存",
        "Already bookmarked" => "该书签已存在",
        "This page was bookmarked already" => "该页面已在书签中",
        "Nothing was saved" => "未保存任何内容",
        "List created" => "列表已创建",
        "List changed" => "列表已更改",
        "Tag created" => "标签已创建",
        "Tag renamed" => "标签已重命名",
        "Highlight changed" => "高亮已更改",
        "Bookmark changed" => "书签已更改",
        "Bookmark deleted" => "书签已删除",
        "Deleted" => "已删除",
        "Added to favorites" => "已加入收藏",
        "Removed from favorites" => "已取消收藏",
        "Moved out of the archive" => "已移出归档",
        "Added to the list" => "已加入列表",
        "Removed from the list" => "已从列表移除",
        "Summary written" => "摘要已生成",
        "Backup started" => "备份已开始",
        "Your Library" => "我的资料库",
        "Item" => "项目",
        "Count" => "数量",
        "Saved Recently" => "最近保存",
        "Period" => "时间段",
        "This week" => "本周",
        "This month" => "本月",
        "This year" => "今年",
        "Top Websites" => "常用网站",
        "Website" => "网站",
        "Top Tags" => "常用标签",
        "Saved From" => "来源",
        "Source" => "来源",
        "By Day" => "按星期",
        "Day" => "星期",
        "By Hour" => "按小时",
        "Hour" => "小时",
        "Storage" => "存储",
        "Total" => "总计",
        "Size" => "大小",
        "Monday" => "星期一",
        "Tuesday" => "星期二",
        "Wednesday" => "星期三",
        "Thursday" => "星期四",
        "Friday" => "星期五",
        "Saturday" => "星期六",
        "Sunday" => "星期日",
        "Karakeep is up to date" => "Karakeep 已是最新版本",
        "Karakeep is running" => "Karakeep 正在运行",
        "Karakeep is stopped" => "Karakeep 已停止",
        "Karakeep was started" => "Karakeep 已启动",
        "Karakeep was updated" => "Karakeep 已更新",
        "Nothing new to install" => "没有可安装的新版本",
        "The update did not finish" => "更新未完成",
        "New images" => "新镜像",
        "Newest version" => "最新版本",
        "Project" => "项目",
        "Image" => "镜像",
        "Version" => "版本",
        "Folder" => "文件夹",
        _ => return None,
    })
}

fn swap(props: &mut Value, keys: &[&str]) {
    for key in keys {
        if let Some(text) = props[*key].as_str().and_then(word) {
            props[*key] = json!(text);
        }
    }
}

/// Translates the frame of a finished view. Rows of the user's data keep their titles.
pub fn translate(mut reply: Value) -> Value {
    swap(&mut reply, &["message", "title"]);
    for action in reply["actions"].as_array_mut().into_iter().flatten() {
        swap(action, &["title"]);
    }
    if reply["root"].is_object() {
        node(&mut reply["root"]);
    }
    reply
}

fn node(value: &mut Value) {
    let kind = value["type"].as_str().unwrap_or_default().to_owned();
    if value["props"].is_object() {
        let props = &mut value["props"];
        let fixed = props["id"].as_str().is_some_and(|id| id.starts_with("fixed-"));
        // The first entries of menus are ours; the rest are the user's lists.
        let own_choice = matches!(props["value"].as_str(), Some("" | "manual" | "smart" | "yellow" | "red" | "green" | "blue"));
        match kind.as_str() {
            "List" => swap(props, &["searchBarPlaceholder"]),
            "List.Section" | "List.EmptyView" => swap(props, &["title", "description"]),
            "List.Dropdown" => swap(props, &["tooltip"]),
            "List.Item" if fixed => swap(props, &["title"]),
            "List.Dropdown.Item" | "Form.Dropdown.Item" if own_choice => swap(props, &["title"]),
            "List.Item" | "List.Dropdown.Item" | "Form.Dropdown.Item" | "Form.TagPicker.Item" => {}
            _ => swap(props, &["title", "placeholder", "label"]),
        }
        if props["searchBarAccessory"].is_object() {
            node(&mut props["searchBarAccessory"]);
        }
    }
    for child in value["children"].as_array_mut().into_iter().flatten() {
        node(child);
    }
    if value["metadata"].is_object() {
        node(&mut value["metadata"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_data_keeps_its_words() {
        let reply = translate(json!({
            "mode": "view", "title": "Tags", "actions": [{"id": "a", "title": "Refresh"}],
            "root": {"type": "List", "props": {"searchBarPlaceholder": "Filter tags"}, "children": [
                {"type": "List.Item", "props": {"id": "t1", "title": "Tags"}, "children": []},
                {"type": "List.Item", "props": {"id": "fixed-archive", "title": "Archive"}, "children": []},
            ]},
        }));
        assert_eq!((&reply["title"], &reply["actions"][0]["title"]), (&json!("标签"), &json!("刷新")));
        assert_eq!(reply["root"]["children"][0]["props"]["title"], "Tags");
        assert_eq!(reply["root"]["children"][1]["props"]["title"], "归档");
        assert_eq!(reply["root"]["props"]["searchBarPlaceholder"], "筛选标签");
        assert_eq!(translate(json!({"mode": "unchanged"}))["mode"], "unchanged");
    }
}
