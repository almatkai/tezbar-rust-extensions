//! A random number that fits the numbering plan of the United States.
use crate::{kit, random};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::text;

/// The geographic area codes of the fifty states and Washington, D.C.
const AREAS: &str = "201 202 203 205 206 207 208 209 210 212 213 214 215 216 217 218 219 220 223 224 225 227 228 229 231 234 239 \
    240 248 251 252 253 254 256 260 262 267 269 270 272 276 279 281 283 301 302 303 304 305 307 308 309 310 312 313 314 315 316 \
    317 318 319 320 321 323 325 326 330 331 332 334 336 337 339 341 346 347 351 352 360 361 364 380 385 386 401 402 404 405 406 \
    407 408 409 410 412 413 414 415 417 419 423 424 425 430 432 434 435 440 442 443 445 447 448 458 463 464 469 470 475 478 479 \
    480 484 501 502 503 504 505 507 508 509 510 512 513 515 516 517 518 520 530 531 534 539 540 541 551 557 559 561 562 563 564 \
    567 570 571 572 573 574 575 580 582 585 586 601 602 603 605 606 607 608 609 610 612 614 615 616 617 618 619 620 623 626 628 \
    629 630 631 636 640 641 646 650 651 656 657 659 660 661 662 667 669 678 680 681 682 689 701 702 703 704 706 707 708 712 713 \
    714 715 716 717 718 719 720 724 725 726 727 728 730 731 732 734 737 740 743 747 754 757 760 762 763 765 769 770 771 772 773 \
    774 775 779 781 785 786 801 802 803 804 805 806 808 810 812 813 814 815 816 817 818 820 826 828 830 831 832 835 838 839 840 \
    843 845 847 848 850 854 856 857 858 859 860 862 863 864 865 870 872 878 901 903 904 906 907 908 909 910 912 913 914 915 916 \
    917 918 919 920 925 928 929 930 931 934 936 937 938 940 941 943 945 947 948 949 951 952 954 956 959 970 971 972 973 978 979 \
    980 984 985 986 989";

/// Ten digits. The exchange after the area code never starts with 0 or 1.
fn number() -> Result<String, String> {
    let areas: Vec<&str> = AREAS.split_whitespace().collect();
    let area = areas[random::below(areas.len())?];
    Ok(format!("{area}{}{:06}", random::below(8)? + 2, random::below(1_000_000)?))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let preferences = &payload["preferences"];
    // The setting is called "area code", but in the original it has always been the country code.
    let prefix = if preferences["includeAreaCode"] == true { "+1" } else { "" };
    let number = format!("{prefix}{}", number()?);
    if text(preferences, "defaultAction") == "paste" {
        kit::paste(ctx, &number).await?;
        return Ok(sdk::no_view(&format!("Pasted Number: {number}")));
    }
    kit::copy(ctx, &number).await?;
    Ok(sdk::no_view(&format!("Copied Number: {number}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_fit_the_plan() {
        assert!(AREAS.split_whitespace().all(|a| a.len() == 3 && !a.ends_with("11") && ('2'..='9').contains(&a.chars().next().unwrap())));
        for _ in 0..500 {
            let number = number().unwrap();
            assert!(number.len() == 10 && number.bytes().all(|b| b.is_ascii_digit()), "{number}");
            assert!(AREAS.contains(&number[..3]) && number.as_bytes()[3] >= b'2', "{number}");
        }
    }
}
