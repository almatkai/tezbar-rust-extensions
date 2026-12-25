//! Where each documentation site keeps its search index. The keys are the public, search-only keys
//! that the sites themselves send to every visitor. Checked on 25 December 2026.
use crate::kit::Source;

pub enum Engine {
    /// The Algolia application.
    Algolia(&'static str),
    /// The Meilisearch server.
    Meilisearch(&'static str),
    /// The index is gone; the site publishes a list of its pages.
    Pages(Source),
}

pub struct Site {
    pub tag: &'static str,
    pub engine: Engine,
    pub key: &'static str,
    pub index: &'static str,
    pub home: &'static str,
    /// Extra parameters of a search, as a JSON object.
    pub extra: &'static str,
}

const EN: &str = "en-US";
const ZH: &str = "zh-CN";
/// The Algolia application that many projects share.
const SHARED: &str = "BH4D9OD16A";

const fn site(tag: &'static str, app: &'static str, key: &'static str, index: &'static str, home: &'static str, extra: &'static str) -> Site {
    Site { tag, engine: Engine::Algolia(app), key, index, home, extra }
}

const fn tauri(tag: &'static str, home: &'static str, extra: &'static str) -> Site {
    let engine = Engine::Meilisearch("https://ms-4ebb96f179f0-1619.fra.meilisearch.io");
    Site { tag, engine, key: "3eb6db150af1abefe000f00386e149dfb5a006932cab55d1ccd810b8672a4e12", index: "docs-v1", home, extra }
}

const fn pages(tag: &'static str, home: &'static str, url: &'static str, file: &'static str) -> Site {
    Site { tag, engine: Engine::Pages(Source { url, file, hours: 24, limit: 4 * 1024 * 1024 }), key: "", index: "", home, extra: "" }
}

/// The versions and languages of one command. The first one is shown at the beginning.
#[rustfmt::skip]
pub fn of(command: &str) -> Option<(&'static str, &'static [Site])> {
    const ANTD: &str = "60ac2c1a7d26ab713757e4a081e133d0";
    const ANTDV: &str = "92003c1d1d07beef165b08446f4224a3";
    const ASTRO: &str = "4440670147c44d744fd8da35ff652518";
    const DENO: &str = "2ed789b2981acd210267b27f03ab47da";
    const ECHARTS: &str = "6ade5f1ff34e94690f9ea38cddcc2f55";
    const ELEMENT: &str = "99caf32e743ba77d78b095b763b8e380";
    const NUXT: &str = "60a01900a4b726d667eab75b6f337592";
    const PNPM: &str = "a337998a623aa8f80d2a97a79d565086";
    const TAILWIND: &str = "5fc87cef58bb80203d2207578309fab6";
    const TAILWIND_OLD: &str = "3df93446658cd9c4e314d4c02a052188";
    const TARO: &str = "3f32982103f4e75dadd86900d26a9315";
    const VITE: &str = "b573aa848fd57fb47d693b531297403c";
    const ROUTER4: &str = "771d10c8c5cc48f7922f15048b4d931c";
    const ROUTER3: &str = "08e7ef7cd3969442874f0dee9dec34be";
    const VUE: &str = "f49cbd92a74532cc55cfbffa5e5a7d01";
    const VUE_CN: &str = "c23eb8e7895f42daeaf2bf6f63eb4bf6";
    const PRESS2: &str = "9a9058b8655746634e01071411c366b8";
    const PRESS1: &str = "3a539aab83105f01761a137c61004d85";
    Some(match command {
        "antd" => ("Antd", &const { [
            site(EN, SHARED, ANTD, "ant_design", "https://ant.design/", r#"{"facetFilters":["tags:en"]}"#),
            site(ZH, SHARED, ANTD, "ant_design", "https://ant.design/index-cn", r#"{"facetFilters":["tags:cn"]}"#),
        ] }),
        "antdv" => ("Antdv", &const { [
            site(EN, SHARED, ANTDV, "antdv", "https://antdv.com/components/overview", r#"{"facetFilters":["tags:en"]}"#),
            site(ZH, SHARED, ANTDV, "antdv", "https://antdv.com/components/overview-cn", r#"{"facetFilters":["tags:cn"]}"#),
        ] }),
        "apollo" => ("Apollo", &const { [site(EN, "Q0CJ63JM7B", "ef1ac4e3c439bc17a8e7572700691efc", "docs", "https://www.apollographql.com/docs", "")] }),
        "arthas" => ("Arthas", &const { [site(EN, "UX8WBNVHHR", "03fb4b6577b57b5dafc792d9ddf66508", "arthas", "https://arthas.aliyun.com/", "")] }),
        "astro" => ("Astro", &const { [
            site(EN, "7AFBU8EPJU", ASTRO, "astro", "https://docs.astro.build/", r#"{"facetFilters":["lang:en"]}"#),
            site(ZH, "7AFBU8EPJU", ASTRO, "astro", "https://docs.astro.build/zh-cn/", r#"{"facetFilters":["lang:zh-cn"]}"#),
        ] }),
        // The original asks for version 5.3, which this index never got; 5.2 is its newest.
        "bootstrap" => ("Bootstrap", &const { [site(EN, "AK7KMZKZHQ", "3151f502c7b9e9dafd5e6372b691a24e", "bootstrap", "https://getbootstrap.com/", r#"{"facetFilters":["version:5.2"]}"#)] }),
        "clerk" => ("Clerk", &const { [site(EN, "RA7W9NZP4T", "52385d30a5ca4460564defe5b2d0ffb1", "prod_sanity", "https://clerk.com", "")] }),
        "dubbo" => ("Dubbo", &const { [site(ZH, "L5F4T9F0I1", "364ae307e1da9d02b2335675e9db1eb1", "apache_dubbo", "https://dubbo.apache.org/", "")] }),
        "echarts" => ("Echarts", &const { [
            site(EN, SHARED, ECHARTS, "apache_echarts", "https://echarts.apache.org/en/index.html", r#"{"facetFilters":["lang:en"]}"#),
            site(ZH, SHARED, ECHARTS, "apache_echarts", "https://echarts.apache.org/zh/index.html", r#"{"facetFilters":["lang:zh"]}"#),
        ] }),
        "flet" => ("Flet", &const { [site(EN, "ESNSJEY7OD", "4b060907ba79d92e8869e9d1ff80bce7", "flet", "https://flet.dev/", "")] }),
        "gitbook" => ("GitBook", &const { [pages(EN, "https://gitbook.com/docs", "https://gitbook.com/docs/llms.txt", "gitbook.txt")] }),
        "homebrew" => ("Homebrew", &const { [site(EN, SHARED, "a57ef92bf2adfae863a201ee43d6b5a1", "brew_all", "https://brew.sh/", "")] }),
        "ipfs" => ("IPFS", &const { [site(EN, SHARED, "e56fc7c611806522df45191e22ed15ac", "ipfs-docs", "https://docs.ipfs.tech/", "")] }),
        "laravel" => ("Laravel", &const { [site("V9 en-US", "E3MIRNPJH5", "1fa3a8fec06eb1858d6ca137211225c0", "laravel", "https://laravel.com/", r#"{"facetFilters":["version:9.x"]}"#)] }),
        "nuxt" => ("Nuxt", &const { [
            site("V3 en-US", "1V8G7N9GF0", NUXT, "nuxtjs", "https://v3.nuxtjs.org/", r#"{"facetFilters":["language:en-US","tags:v3"]}"#),
            site("V2 en-US", "1V8G7N9GF0", NUXT, "nuxtjs", "https://nuxtjs.org/", r#"{"facetFilters":["language:en-US","tags:main"]}"#),
        ] }),
        "nvchad" => ("NvChad", &const { [site(EN, "BOJS19CH35", "c74ee96af1dea95b6e189501983733f8", "nvchad", "https://nvchad.com/", "")] }),
        "pnpm" => ("Pnpm", &const { [
            site(EN, "RAHRBBK2WL", PNPM, "pnpm", "https://pnpm.io/", r#"{"facetFilters":["language:en"]}"#),
            site(ZH, "RAHRBBK2WL", PNPM, "pnpm", "https://pnpm.io/zh", r#"{"facetFilters":["language:zh"]}"#),
        ] }),
        "prettier" => ("Prettier", &const { [site(EN, SHARED, "9fcdb2a62af4c47cc5eecf3d5a747818", "prettier", "https://prettier.io/", "")] }),
        "rsshub" => ("RSSHub", &const { [Site {
            tag: EN, engine: Engine::Meilisearch("https://meilisearch.rsshub.app"), index: "rsshub",
            key: "375c36cd9573a2c1d1e536214158c37120fdd0ba6cd8829f7a848e940cc22245", home: "https://docs.rsshub.app/", extra: "",
        }] }),
        "raycast" => ("Raycast", &const { [pages(EN, "https://developers.raycast.com/", "https://developers.raycast.com/llms.txt", "raycast.txt")] }),
        "react" => ("React", &const { [
            site(EN, SHARED, "36221914cce388c46d0420343e0bb32e", "react", "https://reactjs.org/", ""),
            site(ZH, SHARED, "72499aaa151dba0828babe727c7b86ee", "reactjs_zh-hans", "https://zh-hans.reactjs.org/", ""),
        ] }),
        "react_bootstrap" => ("React Bootstrap", &const { [site(EN, "C38ZI55F9H", "33985ee571397d832ef243988ff4c891", "react_bootstrap_v4", "https://react-bootstrap.github.io/", "")] }),
        "react_native" => ("React Native", &const { [site(EN, "8TDSE0OHGQ", "83cd239c72f9f8b0ed270a04b1185288", "react-native-v2", "https://reactnative.dev/",
            r#"{"facetFilters":["language:en",["docusaurus_tag:default","docusaurus_tag:docs-default-0.69","docusaurus_tag:docs-contributing-current","docusaurus_tag:docs-architecture-current"]]}"#)] }),
        "remix" => ("Remix", &const { [site(EN, "6OHWJSR8G4", "dff56670dbec8494409989d6ec9c8ac2", "remix", "https://remix.run/", "")] }),
        "slidev" => ("Slidev", &const { [
            site(EN, "LCBV6MIFS6", "1ff173fe73b20edc962c1c24c0b1c160", "slidev", "https://sli.dev/", r#"{"facetFilters":["language:en"]}"#),
            site(ZH, SHARED, "1a5c5a504139c58f428974c78c55291d", "slidev", "https://cn.sli.dev/", r#"{"facetFilters":["language:cn"]}"#),
        ] }),
        "taro" => ("Taro", &const { [
            site("V4 zh-CN", SHARED, TARO, "taro-zone", "https://docs.taro.zone/docs/4.x/", r#"{"facetFilters":["language:zh-cn",["docusaurus_tag:default","docusaurus_tag:docs-default-4.x"]]}"#),
            site("V3 zh-CN", SHARED, TARO, "taro-zone", "https://docs.taro.zone/docs/", r#"{"facetFilters":["language:zh-cn",["docusaurus_tag:default","docusaurus_tag:docs-default-3.x"]]}"#),
            site("V2 zh-CN", SHARED, TARO, "taro-zone", "https://docs.taro.zone/docs/2.x/", r#"{"facetFilters":["language:zh-cn",["docusaurus_tag:default","docusaurus_tag:docs-default-2.x"]]}"#),
            site("V1 zh-CN", SHARED, TARO, "taro-zone", "https://docs.taro.zone/docs/1.x/", r#"{"facetFilters":["language:zh-cn",["docusaurus_tag:default","docusaurus_tag:docs-default-1.x"]]}"#),
        ] }),
        "supabase" => ("Supabase", &const { [site(EN, "B3Z5XYG8NS", "0424becc4055d51ec60e54cc37df5574", "prod_docs", "https://supabase.com/docs", "")] }),
        "tailwindcss" => ("TailwindCSS", &const { [
            site("V4 en-US", "KNPXZI5B0M", TAILWIND, "tailwindcss", "https://tailwindcss.com/", r#"{"facetFilters":[["version:v4","version:plus"]]}"#),
            site("V3 en-US", "KNPXZI5B0M", TAILWIND, "tailwindcss", "https://v3.tailwindcss.com/", r#"{"facetFilters":["version:v3"]}"#),
            site("V2 en-US", "KNPXZI5B0M", TAILWIND, "tailwindcss", "https://v2.tailwindcss.com/", r#"{"facetFilters":["version:v2"]}"#),
            site("V1 en-US", SHARED, TAILWIND_OLD, "tailwindcss", "https://v1.tailwindcss.com/", r#"{"facetFilters":["version:v1"]}"#),
            site("V0 en-US", SHARED, TAILWIND_OLD, "tailwindcss", "https://tailwindcss-v0.netlify.app/", r#"{"facetFilters":["version:v0"]}"#),
        ] }),
        "tauri" => ("Tauri", &const { [
            tauri(EN, "https://tauri.app/", r#"{"filter":["lang = en"]}"#),
            tauri(ZH, "https://tauri.app/zh-cn/", r#"{"filter":["lang = zh-cn"]}"#),
            tauri("fr-FR", "https://tauri.app/fr/", r#"{"filter":["lang = fr"]}"#),
            tauri("ko-KR", "https://tauri.app/ko/", r#"{"filter":["lang = ko"]}"#),
            tauri("it-IT", "https://tauri.app/it/", r#"{"filter":["lang = it"]}"#),
        ] }),
        "unidata" => ("Unidata", &const { [site(EN, "LNA1UZCPZB", "3f968df846740a9e2b38e89d8e6ce9fa", "unidata", "https://unidata.app/", r#"{"facetFilters":["lang:en-US"]}"#)] }),
        "vite" => ("Vite", &const { [
            site(EN, SHARED, VITE, "vitejs", "https://vitejs.dev/", ""),
            site(ZH, SHARED, VITE, "vitejs", "https://cn.vitejs.dev/", r#"{"facetFilters":["tags:cn"]}"#),
        ] }),
        "vitest" => ("Vitest", &const { [site(EN, "ZTF29HGJ69", "9c3ced6fed60d2670bb36ab7e8bed8bc", "vitest", "https://vitest.dev/", "")] }),
        "vue_router" => ("Vue Router", &const { [
            site("V4 en-US", "BTNTW3I1XP", ROUTER4, "next_router_vuejs", "https://router.vuejs.org/", r#"{"facetFilters":["lang:en-US"]}"#),
            site("V4 zh-CN", "BTNTW3I1XP", ROUTER4, "next_router_vuejs", "https://router.vuejs.org/zh/", r#"{"facetFilters":["lang:zh-CN"]}"#),
            site("V3 en-US", "LI3RW4C4QI", ROUTER3, "vue-router", "https://v3.router.vuejs.org/", r#"{"facetFilters":["lang:en-US"]}"#),
            site("V3 zh-CN", "LI3RW4C4QI", ROUTER3, "vue-router", "https://v3.router.vuejs.org/zh/", r#"{"facetFilters":["lang:zh-CN"]}"#),
        ] }),
        "vue" => ("Vue", &const { [
            site("V3 en-US", "ML0LEBN7FQ", VUE, "vuejs", "https://vuejs.org/", r#"{"facetFilters":["version:v3"]}"#),
            site("V3 zh-CN", "UURH1MHAF7", VUE_CN, "vuejs_cn2", "https://cn.vuejs.org/", r#"{"facetFilters":["version:v3"]}"#),
            site("V2 en-US", "ML0LEBN7FQ", VUE, "vuejs", "https://v2.vuejs.org/", r#"{"facetFilters":["version:v2"]}"#),
            site("V2 zh-CN", "UURH1MHAF7", VUE_CN, "vuejs_cn2", "https://v2.cn.vuejs.org/", r#"{"facetFilters":["version:v2"]}"#),
        ] }),
        "vueuse" => ("VueUse", &const { [site(EN, SHARED, "a99ef8de1b2b27949975ce96642149c6", "vueuse", "https://vueuse.org/", "")] }),
        "vuepress" => ("Vuepress", &const { [
            site("V2 en-US", "34YFD9IUQ2", PRESS2, "vuepress", "https://v2.vuepress.vuejs.org/", ""),
            site("V2 zh-CN", "34YFD9IUQ2", PRESS2, "vuepress", "https://v2.vuepress.vuejs.org/zh/", r#"{"facetFilters":["lang:zh-CN","tags:v2"]}"#),
            site("V1 en-US", SHARED, PRESS1, "vuepress", "https://vuepress.vuejs.org/", ""),
            site("V1 zh-CN", SHARED, PRESS1, "vuepress", "https://vuepress.vuejs.org/zh/", r#"{"facetFilters":["lang:zh-CN","tags:v1"]}"#),
        ] }),
        "elementplus" => ("ElementPlus", &const { [
            site(EN, "ZM3TI8AKL4", ELEMENT, "element-plus", "https://element-plus.org/en-US/", r#"{"facetFilters":["language:en-US"]}"#),
            site(ZH, "ZM3TI8AKL4", ELEMENT, "element-plus", "https://element-plus.org/zh-CN/", r#"{"facetFilters":["language:zh-CN"]}"#),
        ] }),
        "neovim" => ("Neovim", &const { [site(EN, "X185E15FPG", "b5e6b2f9c636b2b471303205e59832ed", "nvim", "https://neovim.io/", "")] }),
        "less" => ("Less", &const { [site(EN, "LELS6COOLE", "ad081396555d043318b6a9af4f27a9ec", "lesscss", "https://lesscss.org/", "")] }),
        "sass" => ("Sass", &const { [site(EN, "Q9MULQONSV", "2ebc7881b79986f58dc2f424769bf3fc", "sass-lang", "https://sass-lang.com/", "")] }),
        "deno" => ("Deno", &const { [
            site("en-US Manual", "QFPCRZC6WX", DENO, "manual", "https://deno.land/", r#"{"filters":"kind:paragraph"}"#),
            site("en-US Modules", "QFPCRZC6WX", DENO, "modules", "https://deno.land/x/", ""),
        ] }),
        "typescript" => ("TypeScript", &const { [
            site(EN, "BGCDYOIYZ5", "37ee06fa68db6aef451a490df6df7c60", "typescriptlang", "https://www.typescriptlang.org", ""),
            site(ZH, "43GX903BPS", "feff649032d8034cf2a636ef55d96054", "ts-yayujs", "https://yayujs.com/", ""),
        ] }),
        "nextjs" => ("NextJS", &const { [
            pages("en-US App", "https://nextjs.org/docs", "https://nextjs.org/docs/llms.txt", "nextjs-app.txt"),
            pages("en-US Pages", "https://nextjs.org/docs/pages", "https://nextjs.org/docs/pages/llms.txt", "nextjs-pages.txt"),
        ] }),
        "masstransit" => ("MassTransit", &const { [site(EN, "TGRVKMJDRV", "c1b63b1b97fd65692eaf194862ce532b", "masstransit_io", "https://masstransit.io/", r#"{"facetFilters":["lang:en"]}"#)] }),
        "pinia" => ("Pinia", &const { [site(EN, "69Y3N7LHI2", "45441f4b65a2f80329fd45c7cb371fea", "pinia", "https://pinia.vuejs.org/", r#"{"facetFilters":["lang:en-US"]}"#)] }),
        _ => return None,
    })
}
