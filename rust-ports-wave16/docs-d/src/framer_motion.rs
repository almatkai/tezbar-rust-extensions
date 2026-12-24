//! Motion (once Framer Motion): the documentation index of motion.dev and a table of code snippets.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const INDEX: &str = "https://motion.dev/llms.txt";
const WEBSITE: &str = "https://motion.dev/docs";
const INDEX_LIMIT: usize = 4 * 1024 * 1024;

/// Section, icon, and its snippets: name, what it does, code.
type Group = (&'static str, &'static str, &'static [(&'static str, &'static str, &'static str)]);

const SNIPPETS: [Group; 9] = [
    ("Layout", "\u{1f4d0}", &[
        ("layout", "Animate size and position changes after a render", "layout"),
        ("layoutScroll", "Keep layout animations right inside a scrolling element", "layoutScroll"),
        ("LayoutGroup", "Let several components animate layout together", "<LayoutGroup></LayoutGroup>"),
        ("layoutId", "Morph one element into another with the same id", "layoutId=\"\""),
    ]),
    ("Gestures", "\u{1f446}", &[
        ("whileDrag", "Animate while the element is dragged", "whileDrag={{ }}"),
        ("whileFocus", "Animate while the element has visible focus", "whileFocus={{ }}"),
        ("whileHover", "Animate while the pointer is over the element", "whileHover={{ }}"),
        ("onPan", "Follow a pressed pointer once it has moved 3 pixels", "onPan={(e, pointInfo) => { }}"),
        ("whileTap", "Animate while the element is pressed", "whileTap={{ }}"),
    ]),
    ("Scroll", "\u{1f4dc}", &[
        ("whileInView", "Animate while the element is on screen", "whileInView={{ }}"),
        ("viewport", "Set what counts as being on screen", "viewport={{ }}"),
    ]),
    ("Transition", "\u{23f1}\u{fe0f}", &[
        ("delay", "Seconds to wait before the start", "delay: 0"),
        ("delayChildren", "Seconds before child variants start", "delayChildren: 0"),
        ("staggerChildren", "Seconds between the starts of child variants", "staggerChildren: 0"),
        ("staggerDirection", "1 starts with the first child, -1 with the last", "staggerDirection: 1"),
        ("when", "Run before or after the children", "when: false | \"beforeChildren\" | \"afterChildren\""),
        ("repeat", "How often to play again", "repeat: Infinity"),
        ("repeatType", "Restart, turn around or mirror on each repeat", "repeatType: \"loop\" | \"reverse\" | \"mirror\""),
        ("repeatDelay", "Seconds between repeats", "repeatDelay: Infinity"),
        ("type: \"tween\"", "An animation with a fixed duration", "type: \"tween\""),
        ("duration", "Tween: length in seconds", "duration: 0.3"),
        ("ease", "Tween: the easing curve", "ease: \"easeInOut\""),
        ("from", "The value to start from", "from: 90"),
        ("times", "Position of each keyframe between 0 and 1", "times: [0, 0.1, 0.9, 1]"),
        ("type: \"spring\"", "An animation that behaves like a spring", "type: \"spring\""),
        ("duration", "Spring: length in seconds", "duration: 0.3"),
        ("bounce", "Spring: how much it bounces", "bounce: 0.25"),
        ("damping", "Spring: the force that slows it down", "damping: 10"),
        ("mass", "Spring: weight of the moving element", "mass: 1"),
        ("stiffness", "Spring: higher values move more abruptly", "stiffness: 100"),
        ("restSpeed", "Spring: stop below this speed", "restSpeed: 0.01"),
        ("restDelta", "Spring: stop this close to the target", "restDelta: 0.01"),
        ("type: \"inertia\"", "Slow down from the current speed", "type: \"inertia\""),
        ("modifyTarget()", "Inertia: change the calculated target, for example to snap", "modifyTarget: target => Math.round(target / 50) * 50"),
        ("bounceStiffness", "Inertia: stiffness of the bounce at min or max", "bounceStiffness: 500"),
        ("bounceDamping", "Inertia: damping of the bounce at min or max", "bounceDamping: 10"),
        ("power", "Inertia: higher values travel further", "power: 0.8"),
        ("timeConstant", "Inertia: how long slowing down takes", "timeConstant: 700"),
        ("restDelta", "Inertia: stop this close to the target", "restDelta: 0.01"),
        ("min", "Inertia: lowest value", "min: 0"),
        ("max", "Inertia: highest value", "max: 100"),
        ("transitionEnd", "Values to set when the animation is over", "transitionEnd: { }"),
    ]),
    ("Components", "\u{1f9e9}", &[
        ("motion", "Any HTML or SVG element with animation props", "<motion.div initial={{}} animate={{}} exit={{}} />"),
        ("AnimatePresence", "Animate components as they are removed", "<AnimatePresence></AnimatePresence>"),
        ("LazyMotion", "Load animation features later for a smaller bundle", "<LazyMotion features={domAnimation} strict></LazyMotion>"),
        ("MotionConfig", "Default options for everything inside", "<MotionConfig transition={{ duration: 1 }}></MotionConfig>"),
        ("Reorder", "A list that is sorted by dragging",
            "<Reorder.Group values={items} onReorder={setItems}>\n  {items.map(item => (\n    <Reorder.Item key={item} value={item}>\n      {item}\n    </Reorder.Item>\n  ))}\n</Reorder.Group>"),
    ]),
    ("Motion Values", "\u{1f4c8}", &[
        ("useMotionValue()", "Create a value that animates without a render", "const x = useMotionValue(0)"),
        ("useMotionValueEvent()", "React to events of a motion value",
            "useMotionValueEvent(value, \"change\", (latest) => {\n  console.log(latest)\n})"),
        ("useMotionTemplate()", "Put motion values into a string", "const transform = useMotionTemplate`transform(${x}px)`"),
        ("useScroll()", "Scroll position and progress as motion values", "const { scrollY } = useScroll()"),
        ("useSpring()", "A value that follows its target like a spring", "const spring = useSpring(0)"),
        ("useTime()", "Milliseconds since the value was created", "const time = useTime()"),
        ("useTransform()", "Calculate a value from other motion values", "const z = useTransform(() => x.get() + y.get())"),
        ("useWillChange()", "Manage the will-change style", "const willChange = useWillChange()"),
    ]),
    ("Hooks", "\u{1fa9d}", &[
        ("useAnimate()", "The animate function, limited to one component", "const [scope, animate] = useAnimate()"),
        ("useDragControls()", "Start dragging from another element", "const controls = useDragControls()"),
        ("useInView()", "Whether an element is on screen", "const isInView = useInView(ref)"),
        ("useReducedMotion()", "Whether the user asked for less motion", "const shouldReduceMotion = useReducedMotion()"),
    ]),
    ("Universal", "\u{1f30d}", &[
        ("animate", "Start and control an animation from code", "animate(0, 100, {\n  onUpdate: latest => console.log(latest)\n})"),
        ("scroll", "Link an animation to scrolling", "scroll(progress => console.log(progress))"),
        ("inView", "Run code when an element appears on screen",
            "inView(\"li\", ({ target }) => {\n  animate(target, { opacity: 1 })\n})"),
        ("transform", "Map one range of values to another", "const transformer = transform([0, 100], [0, 360])"),
        ("stagger", "Start the animations of several elements one by one", "stagger(0.1, { from: \"center\" })"),
        ("frame", "Run code in the animation loop",
            "frame.read(() => {\n  width = element.getBoundingClientRect().width\n})"),
        ("Easing Functions", "Build an easing curve of your own", "const easing = cubicBezier(.35,.17,.3,.86)"),
    ]),
    ("3D", "\u{1f9ca}", &[
        ("LayoutCamera", "A perspective camera that follows layout animations", "<LayoutCamera position={[0, 0, 5]} />"),
        ("LayoutOrthographicCamera", "An orthographic camera that follows layout animations", "<LayoutOrthographicCamera position={[0, 0, 5]} zoom={40} />"),
        ("MotionCanvas", "A 3D canvas that shares settings with Motion", "<MotionCanvas></MotionCanvas>"),
    ]),
];

/// The documentation for React, JavaScript and Vue. The index also lists articles and tools.
fn pages(index: &str) -> Vec<Value> {
    let mut found = docs::link_lists(index, WEBSITE);
    found.retain(|page| {
        let section = ui::text(page, "section");
        section.contains("docs") && ["React", "JavaScript", "Vue"].iter().any(|name| section.starts_with(name))
    });
    for page in &mut found {
        // A search shows no section headings, so each row names its library.
        page["note"] = ui::text(page, "section").replace(" docs", "").replace(" (paid)", "").into();
        page["subtitle"] = page["text"].take();
    }
    found
}

async fn load() -> Result<Vec<Value>, String> {
    let pages = pages(&docs::get(INDEX, INDEX_LIMIT).await?);
    if pages.is_empty() {
        return Err("The documentation index of motion.dev is empty. The website may have changed.".into());
    }
    Ok(pages)
}

fn snippets() -> Vec<Value> {
    let rows = SNIPPETS.iter().flat_map(|(section, icon, items)| {
        items.iter().map(move |(title, about, code)| {
            json!({"section": section, "icon": icon, "title": title, "subtitle": about, "text": code})
        })
    });
    rows.collect()
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let view = ui::View::default();
    if command == "utilities" {
        let listing = Listing {
            title: "Motion Utilities",
            placeholder: "Search snippets",
            nothing: "No snippets",
            offline: true,
            ..Listing::default()
        };
        return Ok(docs::show_list(view, state, listing, &snippets(), |view, snippet| {
            let [section, title, about, code] = ["section", "title", "subtitle", "text"].map(|key| ui::text(snippet, key));
            let actions = vec![view.action("Copy Utility Value", "copy", code)];
            // Two kinds of transition share some names.
            let mut row = ui::list_item(&format!("{section}/{title}/{about}"), title, about, None, actions);
            row["props"]["icon"] = snippet["icon"].clone();
            row
        }));
    }
    let mut listing =
        Listing { title: "Motion Documentation", placeholder: "Search the documentation", nothing: "No pages", ..Listing::default() };
    Ok(match docs::cached(ctx, "pages", 1, force, load()).await {
        Ok(loaded) => {
            listing.warning = loaded.warning;
            docs::show_list(view, state, listing, docs::list(&loaded.data), |view, page| {
                let mut row = docs::link_row(view, page);
                row["props"]["icon"] = "Document".into();
                row
            })
        }
        Err(reason) => docs::show_failure(view, state, listing, &reason, WEBSITE),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn only_documentation_is_listed() {
        let index = "## Tools for coding agents\n- [Kit](/kit): x\n## React docs\n- [Drag](/docs/react-drag): Drag \u{1f642}\n\
            ## Vue Motion+ docs (paid)\n- [Cursor](/docs/vue-cursor): c\n## AI Kit docs\n- [No](/docs/ai): n\n## Magazine\n- [Old](/m): m";
        assert_eq!(
            pages(index),
            [
                json!({"title": "Drag", "section": "React docs", "note": "React", "subtitle": "Drag \u{1f642}", "text": null, "url": "https://motion.dev/docs/react-drag"}),
                json!({"title": "Cursor", "section": "Vue Motion+ docs (paid)", "note": "Vue Motion+", "subtitle": "c", "text": null, "url": "https://motion.dev/docs/vue-cursor"}),
            ]
        );
        assert!(pages("").is_empty());
    }

    #[test]
    fn every_snippet_has_its_own_row() {
        let rows = snippets();
        let ids: HashSet<String> = rows.iter().map(|r| format!("{}/{}/{}", r["section"], r["title"], r["subtitle"])).collect();
        assert_eq!(ids.len(), rows.len());
        assert!(rows.iter().all(|r| !ui::text(r, "text").is_empty() && ui::text(r, "subtitle").len() <= 80));
    }
}
