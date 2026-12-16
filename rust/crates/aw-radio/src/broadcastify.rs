//! Broadcastify feed pages for NOAA Weather Radio transmitters.
//!
//! Broadcastify's terms don't allow third-party apps to play its live audio,
//! so the app only links to each feed's page and the browser plays it there.
//! The list comes from issue #855 (checked against Broadcastify on
//! 2026-12-10); feeds Broadcastify had deleted are left out.

const FEED_PAGE_BASE: &str = "https://www.broadcastify.com/listen/feed/";

/// `(call_sign, feed_id)`, sorted by call sign.
const FEEDS: &[(&str, u32)] = &[
    ("KDO89", 27479),  // Shrewsbury, MO
    ("KDO94", 39819),  // Akron, OH
    ("KEC49", 27949),  // Mt. Umunhum, CA
    ("KEC57", 34488),  // Fairplay, CA
    ("KEC59", 41213),  // Wichita, KS
    ("KEC60", 47395),  // Delafield, WI
    ("KEC65", 25105),  // Minneapolis, MN
    ("KEC76", 45413),  // Glendale, CO
    ("KEC78", 35369),  // Bacchus, UT
    ("KEC80", 46108),  // Stone Mtn., GA
    ("KEC85", 44404),  // Ridgeland, SC
    ("KEC94", 40917),  // South Mtn., AZ
    ("KGG68", 45289),  // Tomball, TX
    ("KGG95", 27774),  // Fountain City, WI
    ("KHA53", 25099),  // Fairport, NY
    ("KHB31", 46677),  // Winnabow, NC
    ("KHC27", 43189),  // York, SC
    ("KID77", 47543),  // Independence, MO
    ("KIG64", 47601),  // Arnold Site, MN
    ("KIG65", 25292),  // De Pere, WI
    ("KIG76", 48021),  // Haubstadt, IN
    ("KIG78", 42818),  // Riverside County, CA
    ("KIG86", 25193),  // Columbus, OH
    ("KIG98", 47707),  // Goat Mtn., OR
    ("KIH27", 47068),  // Coweta, OK
    ("KIH39", 40866),  // Ashland, KY
    ("KIH42", 39960),  // Covington, KY
    ("KIH43", 27092),  // Floyds Knob, IN
    ("KIH44", 35436),  // Bethelridge, KY
    ("KIH54", 30979),  // WBIQ TV, AL
    ("KIH58", 44848),  // Mt. Cheaha, AL
    ("KIH61", 27971),  // Omaha, NE
    ("KIH62", 46252),  // Bear Mtn., CA
    ("KIH63", 45304),  // Orlando, FL
    ("KJY62", 46678),  // La Porte, IN
    ("KJY85", 46192),  // Statesville, NC
    ("KWN34", 27957),  // Palestine, TX
    ("KWN54", 36396),  // Durango, CO
    ("KWO35", 25412),  // Empire State Building, NY
    ("KWO39", 47939),  // Wood Dale, IL
    ("KXI31", 39607),  // Windom, MN
    ("KXI89", 27231),  // Eatonton, GA
    ("KZZ29", 33156),  // Grand Rapids, MN
    ("KZZ31", 38353),  // Rudeville, NJ
    ("KZZ77", 36944),  // Withee, WI
    ("KZZ78", 39802),  // Ashland, WI
    ("KZZ81", 46216),  // Downers Grove, IL
    ("WNG522", 45305), // Palatka, FL
    ("WNG549", 41264), // Platte County, NE
    ("WNG563", 32110), // Powell, WY
    ("WNG639", 35158), // Agnos - Ash Flat, AR
    ("WNG660", 47299), // Campbell County, WY
    ("WNG689", 46460), // Porter County, IN
    ("WNG694", 43141), // Washington County, AR
    ("WNG698", 44851), // Lorain County, OH
    ("WNG706", 32294), // Garner, NC
    ("WNG712", 46129), // Riverside County, CA
    ("WWF34", 34945),  // Plainwell, MI
    ("WWF56", 34002),  // Richland, WA
    ("WWF64", 27948),  // Mt. Umunhum, CA
    ("WWF70", 30205),  // Waters, MI
    ("WWG20", 44060),  // Virginia Peak, NV
    ("WWG24", 29442),  // Port Townsend, WA
    ("WWG41", 42124),  // Mt. Ord, AZ
    ("WWG42", 42726),  // Signal Peak, AZ
    ("WWG53", 34605),  // Parker, PA
    ("WWG83", 45006),  // Edwardsport, IN
    ("WXJ21", 47541),  // Paris Mtn., SC
    ("WXJ34", 47706),  // Albuquerque, NM
    ("WXJ37", 35195),  // Farmington, NM
    ("WXJ46", 29519),  // Miamisburg, OH
    ("WXJ49", 35079),  // Texarkana, TX
    ("WXJ52", 30688),  // Winslow, AR
    ("WXJ53", 41333),  // Wauka Mtn., GA
    ("WXJ57", 28484),  // Mishawaka, IN
    ("WXJ61", 46999),  // La Russell, MO
    ("WXJ64", 25347),  // Omen Lake, MN
    ("WXJ71", 25174),  // East Peoria, IL
    ("WXJ73", 28956),  // Rock Island, IL
    ("WXJ76", 35658),  // Seymour, IL
    ("WXJ84", 28800),  // Charleston, WV
    ("WXJ87", 46411),  // Middleton Junction, WI
    ("WXJ88", 25437),  // Wheeler, WI
    ("WXJ89", 47092),  // Marathon, WI
    ("WXJ96", 25324),  // Monroe, LA
    ("WXJ97", 39769),  // Lake View, LA
    ("WXK30", 40075),  // College Station, TX
    ("WXK38", 33896),  // Amarillo, TX
    ("WXK42", 25190),  // Fargo, ND
    ("WXK46", 31430),  // Sharps Ridge, TN
    ("WXK48", 30933),  // Chattanooga, TN
    ("WXK49", 44566),  // Memphis, TN
    ("WXK58", 44061),  // Slide Mtn., NV
    ("WXK60", 40770),  // Norton Hill, TN
    ("WXK65", 43386),  // Sandston, VA
    ("WXK67", 45581),  // San Antonio, TX
    ("WXK81", 39228),  // Rossman Rd., MI
    ("WXK84", 47472),  // Fort Dodge, IA
    ("WXK86", 40096),  // Lawton, OK
    ("WXL31", 39277),  // Makyes Rd., NY
    ("WXL39", 39868),  // Allentown, PA
    ("WXL42", 38524),  // Sauratown Mtn., NC
    ("WXL46", 42757),  // Fordland, MO
    ("WXL56", 37459),  // Asheville, NC
    ("WXL57", 25091),  // Johnston, IA
    ("WXL58", 43900),  // Durham, NC
    ("WXL61", 46517),  // Cedar Rapids, IA
    ("WXL67", 47312),  // Angora, NE
    ("WXL68", 35620),  // Sutherland, NE
    ("WXL70", 40128),  // Spencer Mtn., NC
    ("WXL78", 27281),  // St. Anthony, ND
    ("WXL87", 42303),  // Black Mtn., CA
    ("WXL91", 47846),  // Tortugas Mtn., NM
    ("WXL94", 25152),  // Bremer, IA
    ("WXL98", 43350),  // Dodson Mtn., OR
    ("WXM25", 25151),  // Bath, SD
    ("WXM28", 30502),  // Rowena, SD
    ("WXM43", 47840),  // Midland (Frostburg), MD
    ("WXM47", 47327),  // Casper Mtn., WY
    ("WXM66", 46880),  // San Bernardino National Forest, CA
    ("WXN59", 28359),  // Ithaca, NY
    ("WZ2548", 44429), // Eldon, MO
    ("WZ2560", 47885), // Cannonsburg, MI
];

/// The Broadcastify feed page for a transmitter, if it has a feed.
pub fn feed_page_url(call_sign: &str) -> Option<String> {
    let call_sign = call_sign.trim().to_uppercase();
    FEEDS
        .binary_search_by(|(cs, _)| (*cs).cmp(call_sign.as_str()))
        .ok()
        .map(|i| format!("{FEED_PAGE_BASE}{}", FEEDS[i].1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_pages_by_call_sign() {
        assert_eq!(
            feed_page_url(" wxl42 ").as_deref(),
            Some("https://www.broadcastify.com/listen/feed/38524")
        );
        assert_eq!(feed_page_url("KZZ34"), None);
        assert_eq!(feed_page_url(""), None);
    }

    #[test]
    fn feeds_are_sorted_unique_known_transmitters() {
        assert!(FEEDS.windows(2).all(|w| w[0].0 < w[1].0));
        for (call_sign, _) in FEEDS {
            assert!(
                crate::transmitters::find(call_sign).is_some(),
                "{call_sign} is not a known transmitter"
            );
        }
    }
}
