//! Traditional names and numbers. The one-line themes were written for this port.

pub const SIGNS: [(&str, &str); 12] = [
    ("Aries", "♈"),
    ("Taurus", "♉"),
    ("Gemini", "♊"),
    ("Cancer", "♋"),
    ("Leo", "♌"),
    ("Virgo", "♍"),
    ("Libra", "♎"),
    ("Scorpio", "♏"),
    ("Sagittarius", "♐"),
    ("Capricorn", "♑"),
    ("Aquarius", "♒"),
    ("Pisces", "♓"),
];

/// Arab mansion, divine name in Ibn Arabi's order, rating, theme. Each is 1/28 of the zodiac.
pub const MANSIONS: [[&str; 4]; 28] = [
    ["Al-Sharatain", "Al-Badi", "Caution", "A first spark: begin, but begin small."],
    ["Al-Butain", "Al-Ba'ith", "Good", "Gather what you need and secure the ground."],
    ["Al-Thurayya", "Al-Batin", "Very good", "Growth and thankfulness for it."],
    ["Al-Dabaran", "Al-Akhir", "Strictly avoid", "Clear away what is finished."],
    ["Al-Hak'ah", "Al-Zahir", "Good", "Health and care for the body."],
    ["Al-Han'ah", "Al-Hakim", "Very good", "Affection and closer ties."],
    ["Al-Dhira'", "Al-Muhit", "Very good", "Livelihood and good housekeeping."],
    ["Al-Nathrah", "Al-Shakur", "Excellent", "Doors open; matters become clear."],
    ["Al-Tarf", "Al-Ghani", "Avoid", "Promises weigh more than usual."],
    ["Al-Jabhah", "Al-Muqtadir", "Very good", "Relationships show what they are."],
    ["Al-Zubrah", "Al-Rabb", "Excellent", "Harvest what has been tended."],
    ["Al-Sarfah", "Al-'Alim", "Avoid", "Let go and part gently."],
    ["Al-Awwa", "Al-Qahhar", "Very good", "Kind to most undertakings."],
    ["Al-Simak", "Al-Nur", "Excellent", "Patience does more than haste."],
    ["Al-Ghafr", "Al-Musawwir", "Very good", "Hidden things can be found out."],
    ["Al-Zubana", "Al-Muhsi", "Avoid", "Weigh both sides of a bargain."],
    ["Al-Iklil", "Al-Mubin", "Very good", "Guard what matters and draw a line."],
    ["Al-Qalb", "Al-Qabid", "Strictly avoid", "Stand together with allies."],
    ["Al-Shaulah", "Al-Hayy", "Avoid", "Rest and recover."],
    ["Al-Na'aim", "Al-Muhyi", "Good", "Order, practice and discipline."],
    ["Al-Baldah", "Al-Mumit", "Caution", "One thing ends so that another can start."],
    ["Sa'd al-Dhabih", "Al-'Aziz", "Very good", "Mend what was broken."],
    ["Sa'd Bula'", "Al-Razzaq", "Very good", "Finish what was begun."],
    ["Sa'd al-Su'ud", "Al-Mudhill", "Good", "Loosen what binds you."],
    ["Sa'd al-Akhbiyah", "Al-Qawiyy", "Caution", "Quiet, unseen work is protected."],
    ["Al-Fargh al-Awwal", "Al-Latif", "Very good", "Stay alert to small signs."],
    ["Al-Fargh al-Thani", "Al-Jami'", "Excellent", "Bring people together."],
    ["Al-Batn al-Hut", "Rafi' al-Darajat", "Very good", "The circle closes: look back and be still."],
];

/// Vedic nakshatra, ruling planet, deity, what the name means, theme. Each is 1/27 of the
/// sidereal zodiac.
pub const NAKSHATRAS: [[&str; 5]; 27] = [
    ["Ashwini", "Ketu", "Ashwini Kumaras", "horse", "Quick starts, healing and trade."],
    ["Bharani", "Venus", "Yama", "bearer", "Contests and hard cuts, not ceremonies."],
    ["Krittika", "Sun", "Agni", "cutters", "Work with fire and metal."],
    ["Rohini", "Moon", "Brahma", "red one", "Homes, fields and things meant to last."],
    ["Mrigashira", "Mars", "Soma", "deer's head", "Friendship, music and learning."],
    ["Ardra", "Rahu", "Rudra", "moist one", "Research and change from within."],
    ["Punarvasu", "Jupiter", "Aditi", "light returning", "Journeys, trade and moving."],
    ["Pushya", "Saturn", "Brihaspati", "nourisher", "Learning, craft and new trade."],
    ["Ashlesha", "Mercury", "Nagas", "embracer", "Deep study; keep contracts for later."],
    ["Magha", "Ketu", "Pitris", "mighty one", "Boldness and competition."],
    ["Purva Phalguni", "Venus", "Bhaga", "former red one", "Rivalry and strong effort."],
    ["Uttara Phalguni", "Sun", "Aryaman", "latter red one", "Lasting alliances and foundations."],
    ["Hasta", "Moon", "Savitar", "hand", "Handicraft, study and first steps."],
    ["Chitra", "Mars", "Tvashtar", "bright one", "Art, company and marriage."],
    ["Swati", "Rahu", "Vayu", "self-going one", "Transport, trade and travel."],
    ["Vishakha", "Jupiter", "Indra-Agni", "forked branch", "Technical work, not delicate talks."],
    ["Anuradha", "Saturn", "Mitra", "following success", "Friendship, music and study."],
    ["Jyeshtha", "Mercury", "Indra", "eldest", "Inner work while things are unsettled."],
    ["Mula", "Ketu", "Nirriti", "root", "Getting to the bottom and clearing out."],
    ["Purva Ashadha", "Venus", "Apas", "former unbeaten one", "Daring and competition."],
    ["Uttara Ashadha", "Sun", "Vishvadevas", "latter unbeaten one", "Institutions and long plans."],
    ["Shravana", "Moon", "Vishnu", "ear", "Listening, negotiating and moving."],
    ["Dhanishtha", "Mars", "Vasus", "wealthiest", "Trade, transport and change of place."],
    ["Shatabhisha", "Rahu", "Varuna", "hundred healers", "Travel, new work and agreements."],
    ["Purva Bhadrapada", "Jupiter", "Aja Ekapada", "former lucky feet", "Decisive cuts, not celebrations."],
    ["Uttara Bhadrapada", "Saturn", "Ahir Budhnya", "latter lucky feet", "Vows, houses and foundations."],
    ["Revati", "Mercury", "Pushan", "prosperous one", "Friendship, music and study."],
];

/// Chinese lodge, character, traditional width in degrees, theme. Seven belong to each palace.
pub const LODGES: [(&str, &str, u32, &str); 28] = [
    ("Horn", "角", 12, "New cycles and upward movement."),
    ("Neck", "亢", 9, "Hold back; quiet practice goes well."),
    ("Root", "氐", 15, "Depth, stability and long commitments."),
    ("Room", "房", 5, "Trade and talks prosper."),
    ("Heart", "心", 5, "Intense: turn the energy inward."),
    ("Tail", "尾", 18, "Carry things through to the end."),
    ("Winnowing Basket", "箕", 11, "Movement, travel and clearing out."),
    ("Dipper", "斗", 26, "Strategy, planning and study."),
    ("Ox", "牛", 8, "Slow, steady, skilled work."),
    ("Girl", "女", 12, "Modesty, healing and discretion."),
    ("Emptiness", "虚", 10, "Stillness and rest."),
    ("Rooftop", "危", 17, "Shaky footing: take no risks."),
    ("Encampment", "室", 16, "Settle in and build a base."),
    ("Wall", "壁", 9, "Writing, study and protection."),
    ("Legs", "奎", 16, "Leadership, letters and building."),
    ("Bond", "娄", 12, "Bring people and deals together."),
    ("Stomach", "胃", 14, "Store, save and manage."),
    ("Hairy Head", "昴", 11, "Inner light before outer ambition."),
    ("Net", "毕", 17, "Focused pursuit finds its aim."),
    ("Turtle Beak", "觜", 2, "Exact words and clear writing."),
    ("Three Stars", "参", 9, "Separating and letting go."),
    ("Well", "井", 33, "Resources flow: build, trade, learn."),
    ("Ghost", "鬼", 4, "Remembrance and offerings."),
    ("Willow", "柳", 13, "Yield, mourn and heal."),
    ("Star", "星", 7, "Visible action and celebration."),
    ("Extended Net", "张", 18, "Reach out widely."),
    ("Wings", "翼", 18, "Prepare, learn and support others."),
    ("Chariot", "轸", 17, "Transport, travel and trade."),
];

pub const PALACES: [(&str, &str, &str); 4] = [
    ("Azure Dragon", "Dragon", "🐉"),
    ("Black Tortoise", "Tortoise", "🐢"),
    ("White Tiger", "Tiger", "🐅"),
    ("Vermilion Bird", "Bird", "🐦"),
];

pub const HIJRI_MONTHS: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabi I",
    "Rabi II",
    "Jumada I",
    "Jumada II",
    "Rajab",
    "Shaban",
    "Ramadan",
    "Shawwal",
    "Dhul-Qadah",
    "Dhul-Hijjah",
];

/// Element of the ten heavenly stems, two stems each.
pub const ELEMENTS: [&str; 5] = ["Wood", "Fire", "Earth", "Metal", "Water"];

pub const ANIMALS: [(&str, &str); 12] = [
    ("Rat", "🐀"),
    ("Ox", "🐂"),
    ("Tiger", "🐅"),
    ("Rabbit", "🐇"),
    ("Dragon", "🐉"),
    ("Snake", "🐍"),
    ("Horse", "🐴"),
    ("Goat", "🐐"),
    ("Monkey", "🐒"),
    ("Rooster", "🐓"),
    ("Dog", "🐕"),
    ("Pig", "🐖"),
];

pub const TITHIS: [&str; 15] = [
    "Pratipada",
    "Dwitiya",
    "Tritiya",
    "Chaturthi",
    "Panchami",
    "Shashthi",
    "Saptami",
    "Ashtami",
    "Navami",
    "Dashami",
    "Ekadashi",
    "Dwadashi",
    "Trayodashi",
    "Chaturdashi",
    "Purnima",
];

pub const MASAS: [&str; 12] = [
    "Ashwina",
    "Kartika",
    "Margashirsha",
    "Pausha",
    "Magha",
    "Phalguna",
    "Chaitra",
    "Vaishakha",
    "Jyeshtha",
    "Ashadha",
    "Shravana",
    "Bhadrapada",
];

/// From Sunday.
pub const VARAS: [&str; 7] =
    ["Ravivara", "Somavara", "Mangalavara", "Budhavara", "Guruvara", "Shukravara", "Shanivara"];

/// Orbits by E. M. Standish, JPL, "Approximate Positions of the Planets", valid 1800–2050:
/// a, e, I, L, longitude of perihelion, longitude of node; then their change per century.
pub struct Orbit {
    pub at: [f64; 6],
    pub change: [f64; 6],
}

pub const EARTH: Orbit = Orbit {
    at: [1.00000261, 0.01671123, -0.00001531, 100.46457166, 102.93768193, 0.0],
    change: [0.00000562, -0.00004392, -0.01294668, 35999.37244981, 0.32327364, 0.0],
};

pub const PLANETS: [(&str, &str, Orbit); 5] = [
    (
        "Mercury",
        "💫",
        Orbit {
            at: [0.38709927, 0.20563593, 7.00497902, 252.2503235, 77.45779628, 48.33076593],
            change: [0.00000037, 0.00001906, -0.00594749, 149472.67411175, 0.16047689, -0.12534081],
        },
    ),
    (
        "Venus",
        "💖",
        Orbit {
            at: [0.72333566, 0.00677672, 3.39467605, 181.9790995, 131.60246718, 76.67984255],
            change: [0.0000039, -0.00004107, -0.0007889, 58517.81538729, 0.00268329, -0.27769418],
        },
    ),
    (
        "Mars",
        "🔴",
        Orbit {
            at: [1.52371034, 0.0933941, 1.84969142, -4.55343205, -23.94362959, 49.55953891],
            change: [0.00001847, 0.00007882, -0.00813131, 19140.30268499, 0.44441088, -0.29257343],
        },
    ),
    (
        "Jupiter",
        "🟠",
        Orbit {
            at: [5.202887, 0.04838624, 1.30439695, 34.39644051, 14.72847983, 100.47390909],
            change: [-0.00011607, -0.00013253, -0.00183714, 3034.74612775, 0.21252668, 0.20469106],
        },
    ),
    (
        "Saturn",
        "🪐",
        Orbit {
            at: [9.53667594, 0.05386179, 2.48599187, 49.95424423, 92.59887831, 113.66242448],
            change: [-0.0012506, -0.00050991, 0.00193609, 1222.49362201, -0.41897216, -0.28867794],
        },
    ),
];
