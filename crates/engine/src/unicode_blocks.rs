//! Unicode block ranges for .NET `\p{Is…}` regex names (internal notes AC20 / DOC-4).
//!
//! Generated from Unicode 15.1.0 `Blocks.txt`
//! (https://www.unicode.org/Public/15.1.0/ucd/Blocks.txt) by
//! `/tmp/gen_blocks.py` (not checked in — regenerate from a newer
//! `Blocks.txt` when the .NET runtime moves to a newer Unicode version).
//! Names are normalised the way UAX #44 loose matching does it (see the
//! header of `Blocks.txt` itself): lower-cased, spaces, hyphens and
//! underbars ignored, so `IsGreekandCoptic`, `IsGreek-and-Coptic` and
//! `IsGREEK_AND_COPTIC` all find the "Greek and Coptic" block.
//!
//! The surrogate range U+D800..=U+DFFF is cut out of every block: a Rust
//! `&str` can never hold a lone surrogate, so those code points are
//! unmatchable here. Blocks lying entirely inside the surrogates (High /
//! Low Surrogates) therefore have an empty range list, and the translator
//! in `dotnet_regex` expands them to a never-matching class — the faithful
//! equivalent for valid UTF-8 input.

/// Sorted `(normalised-name, ranges)` table; look up with
/// [`block_ranges`].
static BLOCKS: &[(&str, &[(u32, u32)])] = &[
    ("adlam", &[(0x1E900, 0x1E95F)]),                       // Adlam
    ("aegeannumbers", &[(0x10100, 0x1013F)]),               // Aegean Numbers
    ("ahom", &[(0x11700, 0x1174F)]),                        // Ahom
    ("alchemicalsymbols", &[(0x1F700, 0x1F77F)]),           // Alchemical Symbols
    ("alphabeticpresentationforms", &[(0xFB00, 0xFB4F)]),   // Alphabetic Presentation Forms
    ("anatolianhieroglyphs", &[(0x14400, 0x1467F)]),        // Anatolian Hieroglyphs
    ("ancientgreekmusicalnotation", &[(0x1D200, 0x1D24F)]), // Ancient Greek Musical Notation
    ("ancientgreeknumbers", &[(0x10140, 0x1018F)]),         // Ancient Greek Numbers
    ("ancientsymbols", &[(0x10190, 0x101CF)]),              // Ancient Symbols
    ("arabic", &[(0x600, 0x6FF)]),                          // Arabic
    ("arabicextendeda", &[(0x8A0, 0x8FF)]),                 // Arabic Extended-A
    ("arabicextendedb", &[(0x870, 0x89F)]),                 // Arabic Extended-B
    ("arabicextendedc", &[(0x10EC0, 0x10EFF)]),             // Arabic Extended-C
    ("arabicmathematicalalphabeticsymbols", &[(0x1EE00, 0x1EEFF)]), // Arabic Mathematical Alphabetic Symbols
    ("arabicpresentationformsa", &[(0xFB50, 0xFDFF)]),              // Arabic Presentation Forms-A
    ("arabicpresentationformsb", &[(0xFE70, 0xFEFF)]),              // Arabic Presentation Forms-B
    ("arabicsupplement", &[(0x750, 0x77F)]),                        // Arabic Supplement
    ("armenian", &[(0x530, 0x58F)]),                                // Armenian
    ("arrows", &[(0x2190, 0x21FF)]),                                // Arrows
    ("avestan", &[(0x10B00, 0x10B3F)]),                             // Avestan
    ("balinese", &[(0x1B00, 0x1B7F)]),                              // Balinese
    ("bamum", &[(0xA6A0, 0xA6FF)]),                                 // Bamum
    ("bamumsupplement", &[(0x16800, 0x16A3F)]),                     // Bamum Supplement
    ("basiclatin", &[(0x0, 0x7F)]),                                 // Basic Latin
    ("bassavah", &[(0x16AD0, 0x16AFF)]),                            // Bassa Vah
    ("batak", &[(0x1BC0, 0x1BFF)]),                                 // Batak
    ("bengali", &[(0x980, 0x9FF)]),                                 // Bengali
    ("bhaiksuki", &[(0x11C00, 0x11C6F)]),                           // Bhaiksuki
    ("blockelements", &[(0x2580, 0x259F)]),                         // Block Elements
    ("bopomofo", &[(0x3100, 0x312F)]),                              // Bopomofo
    ("bopomofoextended", &[(0x31A0, 0x31BF)]),                      // Bopomofo Extended
    ("boxdrawing", &[(0x2500, 0x257F)]),                            // Box Drawing
    ("brahmi", &[(0x11000, 0x1107F)]),                              // Brahmi
    ("braillepatterns", &[(0x2800, 0x28FF)]),                       // Braille Patterns
    ("buginese", &[(0x1A00, 0x1A1F)]),                              // Buginese
    ("buhid", &[(0x1740, 0x175F)]),                                 // Buhid
    ("byzantinemusicalsymbols", &[(0x1D000, 0x1D0FF)]),             // Byzantine Musical Symbols
    ("carian", &[(0x102A0, 0x102DF)]),                              // Carian
    ("caucasianalbanian", &[(0x10530, 0x1056F)]),                   // Caucasian Albanian
    ("chakma", &[(0x11100, 0x1114F)]),                              // Chakma
    ("cham", &[(0xAA00, 0xAA5F)]),                                  // Cham
    ("cherokee", &[(0x13A0, 0x13FF)]),                              // Cherokee
    ("cherokeesupplement", &[(0xAB70, 0xABBF)]),                    // Cherokee Supplement
    ("chesssymbols", &[(0x1FA00, 0x1FA6F)]),                        // Chess Symbols
    ("chorasmian", &[(0x10FB0, 0x10FDF)]),                          // Chorasmian
    ("cjkcompatibility", &[(0x3300, 0x33FF)]),                      // CJK Compatibility
    ("cjkcompatibilityforms", &[(0xFE30, 0xFE4F)]),                 // CJK Compatibility Forms
    ("cjkcompatibilityideographs", &[(0xF900, 0xFAFF)]),            // CJK Compatibility Ideographs
    (
        "cjkcompatibilityideographssupplement",
        &[(0x2F800, 0x2FA1F)],
    ), // CJK Compatibility Ideographs Supplement
    ("cjkradicalssupplement", &[(0x2E80, 0x2EFF)]),                 // CJK Radicals Supplement
    ("cjkstrokes", &[(0x31C0, 0x31EF)]),                            // CJK Strokes
    ("cjksymbolsandpunctuation", &[(0x3000, 0x303F)]),              // CJK Symbols and Punctuation
    ("cjkunifiedideographs", &[(0x4E00, 0x9FFF)]),                  // CJK Unified Ideographs
    ("cjkunifiedideographsextensiona", &[(0x3400, 0x4DBF)]), // CJK Unified Ideographs Extension A
    ("cjkunifiedideographsextensionb", &[(0x20000, 0x2A6DF)]), // CJK Unified Ideographs Extension B
    ("cjkunifiedideographsextensionc", &[(0x2A700, 0x2B73F)]), // CJK Unified Ideographs Extension C
    ("cjkunifiedideographsextensiond", &[(0x2B740, 0x2B81F)]), // CJK Unified Ideographs Extension D
    ("cjkunifiedideographsextensione", &[(0x2B820, 0x2CEAF)]), // CJK Unified Ideographs Extension E
    ("cjkunifiedideographsextensionf", &[(0x2CEB0, 0x2EBEF)]), // CJK Unified Ideographs Extension F
    ("cjkunifiedideographsextensiong", &[(0x30000, 0x3134F)]), // CJK Unified Ideographs Extension G
    ("cjkunifiedideographsextensionh", &[(0x31350, 0x323AF)]), // CJK Unified Ideographs Extension H
    ("cjkunifiedideographsextensioni", &[(0x2EBF0, 0x2EE5F)]), // CJK Unified Ideographs Extension I
    ("combiningdiacriticalmarks", &[(0x300, 0x36F)]),        // Combining Diacritical Marks
    ("combiningdiacriticalmarksextended", &[(0x1AB0, 0x1AFF)]), // Combining Diacritical Marks Extended
    ("combiningdiacriticalmarksforsymbols", &[(0x20D0, 0x20FF)]), // Combining Diacritical Marks for Symbols
    ("combiningdiacriticalmarkssupplement", &[(0x1DC0, 0x1DFF)]), // Combining Diacritical Marks Supplement
    ("combininghalfmarks", &[(0xFE20, 0xFE2F)]),                  // Combining Half Marks
    ("commonindicnumberforms", &[(0xA830, 0xA83F)]),              // Common Indic Number Forms
    ("controlpictures", &[(0x2400, 0x243F)]),                     // Control Pictures
    ("coptic", &[(0x2C80, 0x2CFF)]),                              // Coptic
    ("copticepactnumbers", &[(0x102E0, 0x102FF)]),                // Coptic Epact Numbers
    ("countingrodnumerals", &[(0x1D360, 0x1D37F)]),               // Counting Rod Numerals
    ("cuneiform", &[(0x12000, 0x123FF)]),                         // Cuneiform
    ("cuneiformnumbersandpunctuation", &[(0x12400, 0x1247F)]), // Cuneiform Numbers and Punctuation
    ("currencysymbols", &[(0x20A0, 0x20CF)]),                  // Currency Symbols
    ("cypriotsyllabary", &[(0x10800, 0x1083F)]),               // Cypriot Syllabary
    ("cyprominoan", &[(0x12F90, 0x12FFF)]),                    // Cypro-Minoan
    ("cyrillic", &[(0x400, 0x4FF)]),                           // Cyrillic
    ("cyrillicextendeda", &[(0x2DE0, 0x2DFF)]),                // Cyrillic Extended-A
    ("cyrillicextendedb", &[(0xA640, 0xA69F)]),                // Cyrillic Extended-B
    ("cyrillicextendedc", &[(0x1C80, 0x1C8F)]),                // Cyrillic Extended-C
    ("cyrillicextendedd", &[(0x1E030, 0x1E08F)]),              // Cyrillic Extended-D
    ("cyrillicsupplement", &[(0x500, 0x52F)]),                 // Cyrillic Supplement
    ("deseret", &[(0x10400, 0x1044F)]),                        // Deseret
    ("devanagari", &[(0x900, 0x97F)]),                         // Devanagari
    ("devanagariextended", &[(0xA8E0, 0xA8FF)]),               // Devanagari Extended
    ("devanagariextendeda", &[(0x11B00, 0x11B5F)]),            // Devanagari Extended-A
    ("dingbats", &[(0x2700, 0x27BF)]),                         // Dingbats
    ("divesakuru", &[(0x11900, 0x1195F)]),                     // Dives Akuru
    ("dogra", &[(0x11800, 0x1184F)]),                          // Dogra
    ("dominotiles", &[(0x1F030, 0x1F09F)]),                    // Domino Tiles
    ("duployan", &[(0x1BC00, 0x1BC9F)]),                       // Duployan
    ("earlydynasticcuneiform", &[(0x12480, 0x1254F)]),         // Early Dynastic Cuneiform
    ("egyptianhieroglyphformatcontrols", &[(0x13430, 0x1345F)]), // Egyptian Hieroglyph Format Controls
    ("egyptianhieroglyphs", &[(0x13000, 0x1342F)]),              // Egyptian Hieroglyphs
    ("elbasan", &[(0x10500, 0x1052F)]),                          // Elbasan
    ("elymaic", &[(0x10FE0, 0x10FFF)]),                          // Elymaic
    ("emoticons", &[(0x1F600, 0x1F64F)]),                        // Emoticons
    ("enclosedalphanumerics", &[(0x2460, 0x24FF)]),              // Enclosed Alphanumerics
    ("enclosedalphanumericsupplement", &[(0x1F100, 0x1F1FF)]),   // Enclosed Alphanumeric Supplement
    ("enclosedcjklettersandmonths", &[(0x3200, 0x32FF)]),        // Enclosed CJK Letters and Months
    ("enclosedideographicsupplement", &[(0x1F200, 0x1F2FF)]),    // Enclosed Ideographic Supplement
    ("ethiopic", &[(0x1200, 0x137F)]),                           // Ethiopic
    ("ethiopicextended", &[(0x2D80, 0x2DDF)]),                   // Ethiopic Extended
    ("ethiopicextendeda", &[(0xAB00, 0xAB2F)]),                  // Ethiopic Extended-A
    ("ethiopicextendedb", &[(0x1E7E0, 0x1E7FF)]),                // Ethiopic Extended-B
    ("ethiopicsupplement", &[(0x1380, 0x139F)]),                 // Ethiopic Supplement
    ("generalpunctuation", &[(0x2000, 0x206F)]),                 // General Punctuation
    ("geometricshapes", &[(0x25A0, 0x25FF)]),                    // Geometric Shapes
    ("geometricshapesextended", &[(0x1F780, 0x1F7FF)]),          // Geometric Shapes Extended
    ("georgian", &[(0x10A0, 0x10FF)]),                           // Georgian
    ("georgianextended", &[(0x1C90, 0x1CBF)]),                   // Georgian Extended
    ("georgiansupplement", &[(0x2D00, 0x2D2F)]),                 // Georgian Supplement
    ("glagolitic", &[(0x2C00, 0x2C5F)]),                         // Glagolitic
    ("glagoliticsupplement", &[(0x1E000, 0x1E02F)]),             // Glagolitic Supplement
    ("gothic", &[(0x10330, 0x1034F)]),                           // Gothic
    ("grantha", &[(0x11300, 0x1137F)]),                          // Grantha
    ("greekandcoptic", &[(0x370, 0x3FF)]),                       // Greek and Coptic
    ("greekextended", &[(0x1F00, 0x1FFF)]),                      // Greek Extended
    ("gujarati", &[(0xA80, 0xAFF)]),                             // Gujarati
    ("gunjalagondi", &[(0x11D60, 0x11DAF)]),                     // Gunjala Gondi
    ("gurmukhi", &[(0xA00, 0xA7F)]),                             // Gurmukhi
    ("halfwidthandfullwidthforms", &[(0xFF00, 0xFFEF)]),         // Halfwidth and Fullwidth Forms
    ("hangulcompatibilityjamo", &[(0x3130, 0x318F)]),            // Hangul Compatibility Jamo
    ("hanguljamo", &[(0x1100, 0x11FF)]),                         // Hangul Jamo
    ("hanguljamoextendeda", &[(0xA960, 0xA97F)]),                // Hangul Jamo Extended-A
    ("hanguljamoextendedb", &[(0xD7B0, 0xD7FF)]),                // Hangul Jamo Extended-B
    ("hangulsyllables", &[(0xAC00, 0xD7AF)]),                    // Hangul Syllables
    ("hanifirohingya", &[(0x10D00, 0x10D3F)]),                   // Hanifi Rohingya
    ("hanunoo", &[(0x1720, 0x173F)]),                            // Hanunoo
    ("hatran", &[(0x108E0, 0x108FF)]),                           // Hatran
    ("hebrew", &[(0x590, 0x5FF)]),                               // Hebrew
    ("highprivateusesurrogates", &[]),                           // High Private Use Surrogates
    ("highsurrogates", &[]),                                     // High Surrogates
    ("hiragana", &[(0x3040, 0x309F)]),                           // Hiragana
    ("ideographicdescriptioncharacters", &[(0x2FF0, 0x2FFF)]), // Ideographic Description Characters
    ("ideographicsymbolsandpunctuation", &[(0x16FE0, 0x16FFF)]), // Ideographic Symbols and Punctuation
    ("imperialaramaic", &[(0x10840, 0x1085F)]),                  // Imperial Aramaic
    ("indicsiyaqnumbers", &[(0x1EC70, 0x1ECBF)]),                // Indic Siyaq Numbers
    ("inscriptionalpahlavi", &[(0x10B60, 0x10B7F)]),             // Inscriptional Pahlavi
    ("inscriptionalparthian", &[(0x10B40, 0x10B5F)]),            // Inscriptional Parthian
    ("ipaextensions", &[(0x250, 0x2AF)]),                        // IPA Extensions
    ("javanese", &[(0xA980, 0xA9DF)]),                           // Javanese
    ("kaithi", &[(0x11080, 0x110CF)]),                           // Kaithi
    ("kaktoviknumerals", &[(0x1D2C0, 0x1D2DF)]),                 // Kaktovik Numerals
    ("kanaextendeda", &[(0x1B100, 0x1B12F)]),                    // Kana Extended-A
    ("kanaextendedb", &[(0x1AFF0, 0x1AFFF)]),                    // Kana Extended-B
    ("kanasupplement", &[(0x1B000, 0x1B0FF)]),                   // Kana Supplement
    ("kanbun", &[(0x3190, 0x319F)]),                             // Kanbun
    ("kangxiradicals", &[(0x2F00, 0x2FDF)]),                     // Kangxi Radicals
    ("kannada", &[(0xC80, 0xCFF)]),                              // Kannada
    ("katakana", &[(0x30A0, 0x30FF)]),                           // Katakana
    ("katakanaphoneticextensions", &[(0x31F0, 0x31FF)]),         // Katakana Phonetic Extensions
    ("kawi", &[(0x11F00, 0x11F5F)]),                             // Kawi
    ("kayahli", &[(0xA900, 0xA92F)]),                            // Kayah Li
    ("kharoshthi", &[(0x10A00, 0x10A5F)]),                       // Kharoshthi
    ("khitansmallscript", &[(0x18B00, 0x18CFF)]),                // Khitan Small Script
    ("khmer", &[(0x1780, 0x17FF)]),                              // Khmer
    ("khmersymbols", &[(0x19E0, 0x19FF)]),                       // Khmer Symbols
    ("khojki", &[(0x11200, 0x1124F)]),                           // Khojki
    ("khudawadi", &[(0x112B0, 0x112FF)]),                        // Khudawadi
    ("lao", &[(0xE80, 0xEFF)]),                                  // Lao
    ("latin1supplement", &[(0x80, 0xFF)]),                       // Latin-1 Supplement
    ("latinextendeda", &[(0x100, 0x17F)]),                       // Latin Extended-A
    ("latinextendedadditional", &[(0x1E00, 0x1EFF)]),            // Latin Extended Additional
    ("latinextendedb", &[(0x180, 0x24F)]),                       // Latin Extended-B
    ("latinextendedc", &[(0x2C60, 0x2C7F)]),                     // Latin Extended-C
    ("latinextendedd", &[(0xA720, 0xA7FF)]),                     // Latin Extended-D
    ("latinextendede", &[(0xAB30, 0xAB6F)]),                     // Latin Extended-E
    ("latinextendedf", &[(0x10780, 0x107BF)]),                   // Latin Extended-F
    ("latinextendedg", &[(0x1DF00, 0x1DFFF)]),                   // Latin Extended-G
    ("lepcha", &[(0x1C00, 0x1C4F)]),                             // Lepcha
    ("letterlikesymbols", &[(0x2100, 0x214F)]),                  // Letterlike Symbols
    ("limbu", &[(0x1900, 0x194F)]),                              // Limbu
    ("lineara", &[(0x10600, 0x1077F)]),                          // Linear A
    ("linearbideograms", &[(0x10080, 0x100FF)]),                 // Linear B Ideograms
    ("linearbsyllabary", &[(0x10000, 0x1007F)]),                 // Linear B Syllabary
    ("lisu", &[(0xA4D0, 0xA4FF)]),                               // Lisu
    ("lisusupplement", &[(0x11FB0, 0x11FBF)]),                   // Lisu Supplement
    ("lowsurrogates", &[]),                                      // Low Surrogates
    ("lycian", &[(0x10280, 0x1029F)]),                           // Lycian
    ("lydian", &[(0x10920, 0x1093F)]),                           // Lydian
    ("mahajani", &[(0x11150, 0x1117F)]),                         // Mahajani
    ("mahjongtiles", &[(0x1F000, 0x1F02F)]),                     // Mahjong Tiles
    ("makasar", &[(0x11EE0, 0x11EFF)]),                          // Makasar
    ("malayalam", &[(0xD00, 0xD7F)]),                            // Malayalam
    ("mandaic", &[(0x840, 0x85F)]),                              // Mandaic
    ("manichaean", &[(0x10AC0, 0x10AFF)]),                       // Manichaean
    ("marchen", &[(0x11C70, 0x11CBF)]),                          // Marchen
    ("masaramgondi", &[(0x11D00, 0x11D5F)]),                     // Masaram Gondi
    ("mathematicalalphanumericsymbols", &[(0x1D400, 0x1D7FF)]), // Mathematical Alphanumeric Symbols
    ("mathematicaloperators", &[(0x2200, 0x22FF)]),             // Mathematical Operators
    ("mayannumerals", &[(0x1D2E0, 0x1D2FF)]),                   // Mayan Numerals
    ("medefaidrin", &[(0x16E40, 0x16E9F)]),                     // Medefaidrin
    ("meeteimayek", &[(0xABC0, 0xABFF)]),                       // Meetei Mayek
    ("meeteimayekextensions", &[(0xAAE0, 0xAAFF)]),             // Meetei Mayek Extensions
    ("mendekikakui", &[(0x1E800, 0x1E8DF)]),                    // Mende Kikakui
    ("meroiticcursive", &[(0x109A0, 0x109FF)]),                 // Meroitic Cursive
    ("meroitichieroglyphs", &[(0x10980, 0x1099F)]),             // Meroitic Hieroglyphs
    ("miao", &[(0x16F00, 0x16F9F)]),                            // Miao
    ("miscellaneousmathematicalsymbolsa", &[(0x27C0, 0x27EF)]), // Miscellaneous Mathematical Symbols-A
    ("miscellaneousmathematicalsymbolsb", &[(0x2980, 0x29FF)]), // Miscellaneous Mathematical Symbols-B
    ("miscellaneoussymbols", &[(0x2600, 0x26FF)]),              // Miscellaneous Symbols
    ("miscellaneoussymbolsandarrows", &[(0x2B00, 0x2BFF)]),     // Miscellaneous Symbols and Arrows
    ("miscellaneoussymbolsandpictographs", &[(0x1F300, 0x1F5FF)]), // Miscellaneous Symbols and Pictographs
    ("miscellaneoustechnical", &[(0x2300, 0x23FF)]),               // Miscellaneous Technical
    ("modi", &[(0x11600, 0x1165F)]),                               // Modi
    ("modifiertoneletters", &[(0xA700, 0xA71F)]),                  // Modifier Tone Letters
    ("mongolian", &[(0x1800, 0x18AF)]),                            // Mongolian
    ("mongoliansupplement", &[(0x11660, 0x1167F)]),                // Mongolian Supplement
    ("mro", &[(0x16A40, 0x16A6F)]),                                // Mro
    ("multani", &[(0x11280, 0x112AF)]),                            // Multani
    ("musicalsymbols", &[(0x1D100, 0x1D1FF)]),                     // Musical Symbols
    ("myanmar", &[(0x1000, 0x109F)]),                              // Myanmar
    ("myanmarextendeda", &[(0xAA60, 0xAA7F)]),                     // Myanmar Extended-A
    ("myanmarextendedb", &[(0xA9E0, 0xA9FF)]),                     // Myanmar Extended-B
    ("nabataean", &[(0x10880, 0x108AF)]),                          // Nabataean
    ("nagmundari", &[(0x1E4D0, 0x1E4FF)]),                         // Nag Mundari
    ("nandinagari", &[(0x119A0, 0x119FF)]),                        // Nandinagari
    ("newa", &[(0x11400, 0x1147F)]),                               // Newa
    ("newtailue", &[(0x1980, 0x19DF)]),                            // New Tai Lue
    ("nko", &[(0x7C0, 0x7FF)]),                                    // NKo
    ("numberforms", &[(0x2150, 0x218F)]),                          // Number Forms
    ("nushu", &[(0x1B170, 0x1B2FF)]),                              // Nushu
    ("nyiakengpuachuehmong", &[(0x1E100, 0x1E14F)]),               // Nyiakeng Puachue Hmong
    ("ogham", &[(0x1680, 0x169F)]),                                // Ogham
    ("olchiki", &[(0x1C50, 0x1C7F)]),                              // Ol Chiki
    ("oldhungarian", &[(0x10C80, 0x10CFF)]),                       // Old Hungarian
    ("olditalic", &[(0x10300, 0x1032F)]),                          // Old Italic
    ("oldnortharabian", &[(0x10A80, 0x10A9F)]),                    // Old North Arabian
    ("oldpermic", &[(0x10350, 0x1037F)]),                          // Old Permic
    ("oldpersian", &[(0x103A0, 0x103DF)]),                         // Old Persian
    ("oldsogdian", &[(0x10F00, 0x10F2F)]),                         // Old Sogdian
    ("oldsoutharabian", &[(0x10A60, 0x10A7F)]),                    // Old South Arabian
    ("oldturkic", &[(0x10C00, 0x10C4F)]),                          // Old Turkic
    ("olduyghur", &[(0x10F70, 0x10FAF)]),                          // Old Uyghur
    ("opticalcharacterrecognition", &[(0x2440, 0x245F)]),          // Optical Character Recognition
    ("oriya", &[(0xB00, 0xB7F)]),                                  // Oriya
    ("ornamentaldingbats", &[(0x1F650, 0x1F67F)]),                 // Ornamental Dingbats
    ("osage", &[(0x104B0, 0x104FF)]),                              // Osage
    ("osmanya", &[(0x10480, 0x104AF)]),                            // Osmanya
    ("ottomansiyaqnumbers", &[(0x1ED00, 0x1ED4F)]),                // Ottoman Siyaq Numbers
    ("pahawhhmong", &[(0x16B00, 0x16B8F)]),                        // Pahawh Hmong
    ("palmyrene", &[(0x10860, 0x1087F)]),                          // Palmyrene
    ("paucinhau", &[(0x11AC0, 0x11AFF)]),                          // Pau Cin Hau
    ("phagspa", &[(0xA840, 0xA87F)]),                              // Phags-pa
    ("phaistosdisc", &[(0x101D0, 0x101FF)]),                       // Phaistos Disc
    ("phoenician", &[(0x10900, 0x1091F)]),                         // Phoenician
    ("phoneticextensions", &[(0x1D00, 0x1D7F)]),                   // Phonetic Extensions
    ("phoneticextensionssupplement", &[(0x1D80, 0x1DBF)]),         // Phonetic Extensions Supplement
    ("playingcards", &[(0x1F0A0, 0x1F0FF)]),                       // Playing Cards
    ("privateusearea", &[(0xE000, 0xF8FF)]),                       // Private Use Area
    ("psalterpahlavi", &[(0x10B80, 0x10BAF)]),                     // Psalter Pahlavi
    ("rejang", &[(0xA930, 0xA95F)]),                               // Rejang
    ("ruminumeralsymbols", &[(0x10E60, 0x10E7F)]),                 // Rumi Numeral Symbols
    ("runic", &[(0x16A0, 0x16FF)]),                                // Runic
    ("samaritan", &[(0x800, 0x83F)]),                              // Samaritan
    ("saurashtra", &[(0xA880, 0xA8DF)]),                           // Saurashtra
    ("sharada", &[(0x11180, 0x111DF)]),                            // Sharada
    ("shavian", &[(0x10450, 0x1047F)]),                            // Shavian
    ("shorthandformatcontrols", &[(0x1BCA0, 0x1BCAF)]),            // Shorthand Format Controls
    ("siddham", &[(0x11580, 0x115FF)]),                            // Siddham
    ("sinhala", &[(0xD80, 0xDFF)]),                                // Sinhala
    ("sinhalaarchaicnumbers", &[(0x111E0, 0x111FF)]),              // Sinhala Archaic Numbers
    ("smallformvariants", &[(0xFE50, 0xFE6F)]),                    // Small Form Variants
    ("smallkanaextension", &[(0x1B130, 0x1B16F)]),                 // Small Kana Extension
    ("sogdian", &[(0x10F30, 0x10F6F)]),                            // Sogdian
    ("sorasompeng", &[(0x110D0, 0x110FF)]),                        // Sora Sompeng
    ("soyombo", &[(0x11A50, 0x11AAF)]),                            // Soyombo
    ("spacingmodifierletters", &[(0x2B0, 0x2FF)]),                 // Spacing Modifier Letters
    ("specials", &[(0xFFF0, 0xFFFF)]),                             // Specials
    ("sundanese", &[(0x1B80, 0x1BBF)]),                            // Sundanese
    ("sundanesesupplement", &[(0x1CC0, 0x1CCF)]),                  // Sundanese Supplement
    ("superscriptsandsubscripts", &[(0x2070, 0x209F)]),            // Superscripts and Subscripts
    ("supplementalarrowsa", &[(0x27F0, 0x27FF)]),                  // Supplemental Arrows-A
    ("supplementalarrowsb", &[(0x2900, 0x297F)]),                  // Supplemental Arrows-B
    ("supplementalarrowsc", &[(0x1F800, 0x1F8FF)]),                // Supplemental Arrows-C
    ("supplementalmathematicaloperators", &[(0x2A00, 0x2AFF)]), // Supplemental Mathematical Operators
    ("supplementalpunctuation", &[(0x2E00, 0x2E7F)]),           // Supplemental Punctuation
    ("supplementalsymbolsandpictographs", &[(0x1F900, 0x1F9FF)]), // Supplemental Symbols and Pictographs
    ("supplementaryprivateuseareaa", &[(0xF0000, 0xFFFFF)]), // Supplementary Private Use Area-A
    ("supplementaryprivateuseareab", &[(0x100000, 0x10FFFF)]), // Supplementary Private Use Area-B
    ("suttonsignwriting", &[(0x1D800, 0x1DAAF)]),            // Sutton SignWriting
    ("sylotinagri", &[(0xA800, 0xA82F)]),                    // Syloti Nagri
    ("symbolsandpictographsextendeda", &[(0x1FA70, 0x1FAFF)]), // Symbols and Pictographs Extended-A
    ("symbolsforlegacycomputing", &[(0x1FB00, 0x1FBFF)]),    // Symbols for Legacy Computing
    ("syriac", &[(0x700, 0x74F)]),                           // Syriac
    ("syriacsupplement", &[(0x860, 0x86F)]),                 // Syriac Supplement
    ("tagalog", &[(0x1700, 0x171F)]),                        // Tagalog
    ("tagbanwa", &[(0x1760, 0x177F)]),                       // Tagbanwa
    ("tags", &[(0xE0000, 0xE007F)]),                         // Tags
    ("taile", &[(0x1950, 0x197F)]),                          // Tai Le
    ("taitham", &[(0x1A20, 0x1AAF)]),                        // Tai Tham
    ("taiviet", &[(0xAA80, 0xAADF)]),                        // Tai Viet
    ("taixuanjingsymbols", &[(0x1D300, 0x1D35F)]),           // Tai Xuan Jing Symbols
    ("takri", &[(0x11680, 0x116CF)]),                        // Takri
    ("tamil", &[(0xB80, 0xBFF)]),                            // Tamil
    ("tamilsupplement", &[(0x11FC0, 0x11FFF)]),              // Tamil Supplement
    ("tangsa", &[(0x16A70, 0x16ACF)]),                       // Tangsa
    ("tangut", &[(0x17000, 0x187FF)]),                       // Tangut
    ("tangutcomponents", &[(0x18800, 0x18AFF)]),             // Tangut Components
    ("tangutsupplement", &[(0x18D00, 0x18D7F)]),             // Tangut Supplement
    ("telugu", &[(0xC00, 0xC7F)]),                           // Telugu
    ("thaana", &[(0x780, 0x7BF)]),                           // Thaana
    ("thai", &[(0xE00, 0xE7F)]),                             // Thai
    ("tibetan", &[(0xF00, 0xFFF)]),                          // Tibetan
    ("tifinagh", &[(0x2D30, 0x2D7F)]),                       // Tifinagh
    ("tirhuta", &[(0x11480, 0x114DF)]),                      // Tirhuta
    ("toto", &[(0x1E290, 0x1E2BF)]),                         // Toto
    ("transportandmapsymbols", &[(0x1F680, 0x1F6FF)]),       // Transport and Map Symbols
    ("ugaritic", &[(0x10380, 0x1039F)]),                     // Ugaritic
    ("unifiedcanadianaboriginalsyllabics", &[(0x1400, 0x167F)]), // Unified Canadian Aboriginal Syllabics
    (
        "unifiedcanadianaboriginalsyllabicsextended",
        &[(0x18B0, 0x18FF)],
    ), // Unified Canadian Aboriginal Syllabics Extended
    (
        "unifiedcanadianaboriginalsyllabicsextendeda",
        &[(0x11AB0, 0x11ABF)],
    ), // Unified Canadian Aboriginal Syllabics Extended-A
    ("vai", &[(0xA500, 0xA63F)]),                                // Vai
    ("variationselectors", &[(0xFE00, 0xFE0F)]),                 // Variation Selectors
    ("variationselectorssupplement", &[(0xE0100, 0xE01EF)]),     // Variation Selectors Supplement
    ("vedicextensions", &[(0x1CD0, 0x1CFF)]),                    // Vedic Extensions
    ("verticalforms", &[(0xFE10, 0xFE1F)]),                      // Vertical Forms
    ("vithkuqi", &[(0x10570, 0x105BF)]),                         // Vithkuqi
    ("wancho", &[(0x1E2C0, 0x1E2FF)]),                           // Wancho
    ("warangciti", &[(0x118A0, 0x118FF)]),                       // Warang Citi
    ("yezidi", &[(0x10E80, 0x10EBF)]),                           // Yezidi
    ("yijinghexagramsymbols", &[(0x4DC0, 0x4DFF)]),              // Yijing Hexagram Symbols
    ("yiradicals", &[(0xA490, 0xA4CF)]),                         // Yi Radicals
    ("yisyllables", &[(0xA000, 0xA48F)]),                        // Yi Syllables
    ("zanabazarsquare", &[(0x11A00, 0x11A4F)]),                  // Zanabazar Square
    ("znamennymusicalnotation", &[(0x1CF00, 0x1CFCF)]),          // Znamenny Musical Notation
];
/// Ranges of the Unicode block whose normalised name is `name`
/// (lower-cased, spaces/hyphens/underbars stripped), or `None` when no
/// block has that name. `name` must already be normalised; see
/// [`normalise_block_name`].
pub(crate) fn block_ranges(name: &str) -> Option<&'static [(u32, u32)]> {
    BLOCKS
        .binary_search_by(|(n, _)| n.cmp(&name))
        .ok()
        .map(|i| BLOCKS[i].1)
}

/// Normalise a block name the way .NET / UAX #44 loose matching does:
/// lower-case, drop spaces, hyphens and underbars.
pub(crate) fn normalise_block_name(name: &str) -> String {
    name.chars()
        .filter(|c| *c != ' ' && *c != '-' && *c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect()
}
