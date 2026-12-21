//! Key sequences whose result must equal nvim's: operators over motions,
//! Visual-mode motions, puts, `<C-a>`, and a few ex commands.
//!
//! Every row was produced by `nvim --clean --noplugin` (keys fed without
//! mappings, `startofline expandtab shiftwidth=4`): the text and the
//! zero-based cursor it ended with.

use crate::helpers;
use helpers::EditorTest;

const A: &str = "one two three four five\nsecond (a, b) line\nthird\n";
const B: &str = "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n";
const C: &str = "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n";
const D: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
const E: &str = "foo.bar(baz[1], {k: v});\n<div class=\"x\">text</div>\n'single' `tick` \"dq\"\n";

const F: &str = "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n";

type Case = (&'static str, &'static str, &'static str, (usize, usize));

fn assert_matches_nvim(cases: &[Case]) {
    let mut failures = Vec::new();
    for &(text, keys, expected, cursor) in cases {
        let mut test = EditorTest::new(text);
        test.keys(keys);
        let got = (test.buffer_content(), test.cursor());
        if got != (expected.to_string(), cursor) {
            failures.push(format!(
                "{keys}\n  nvim: {expected:?} {cursor:?}\n  ovim: {:?} {:?}",
                got.0, got.1
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn operators_over_motions() {
    assert_matches_nvim(&[
        // A count on `$`, `D` and `C` reaches into the following lines.
        (A, "wd2$", "one \nthird\n", (0, 3)),
        (A, "w2D", "one \nthird\n", (0, 3)),
        (A, "w2CX<Esc>", "one X\nthird\n", (0, 4)),
        (A, "wc2$X<Esc>", "one X\nthird\n", (0, 4)),
        (A, "wg~2$", "one TWO THREE FOUR FIVE\nSECOND (A, B) LINE\nthird\n", (0, 4)),
        (D, "8Gd4$", "a\nb\nc\nd\ne\nf\ng\n", (6, 0)),
        // ... and fails on the last line, where there is no line below.
        (A, "Gd2$", "one two three four five\nsecond (a, b) line\nthird\n", (2, 0)),
        (A, "G2D", "one two three four five\nsecond (a, b) line\nthird\n", (2, 0)),
        (A, "w2Dj.", "one \nthird\n", (1, 3)),
        // `%` after an operator looks for a bracket further along the line.
        (A, "jd%", "one two three four five\n line\nthird\n", (1, 0)),
        (A, "jc%X<Esc>", "one two three four five\nX line\nthird\n", (1, 0)),
        (A, "jy%P", "one two three four five\nsecond (a, b)second (a, b) line\nthird\n", (1, 12)),
        (E, "$F1d%", "foo.bar(baz], {k: v});\n<div class=\"x\">text</div>\n'single' `tick` \"dq\"\n", (0, 11)),
        (E, "f(c%X<Esc>f{.", "foo.barX;\n<div class=\"x\">text</div>\n'single' `tick` \"dq\"\n", (0, 7)),
        // `.` repeats an operator over any motion.
        (A, "wdgej.", "onwo three four fivond (a, b) line\nthird\n", (0, 19)),
        (A, "d3|j.", "e two three four five\ncond (a, b) line\nthird\n", (1, 0)),
        (A, "fod;.", "one twur five\nsecond (a, b) line\nthird\n", (0, 6)),
        (B, "jwc}X<Esc>", "fn main() {\n    X\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        (A, "wcgeX<Esc>w.", "onXwXhree four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "c3|X<Esc>j.", "Xe two three four five\nXcond (a, b) line\nthird\n", (1, 0)),
        (A, "w2CX<Esc>gg.", "X\n", (0, 0)),
        // A delete over several lines that starts in the indent takes them whole.
        (A, "jd2$", "one two three four five\n", (0, 0)),
        (B, "jd/y<CR>", "fn main() {\ny(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 0)),
        // `gp` and `gP` leave the cursor after the text.
        (A, "wyiwjgp", "one two three four five\nsecontwod (a, b) line\nthird\n", (1, 8)),
        (A, "yyjgp", "one two three four five\nsecond (a, b) line\none two three four five\nthird\n", (3, 0)),
        (A, "yyjgP", "one two three four five\none two three four five\nsecond (a, b) line\nthird\n", (2, 0)),
        (A, "ywgP", "one one two three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "yyGgp", "one two three four five\nsecond (a, b) line\nthird\none two three four five\n", (3, 0)),
        (A, "ywgp.", "oone none e two three four five\nsecond (a, b) line\nthird\n", (0, 10)),
        (A, "yyjgp.", "one two three four five\nsecond (a, b) line\none two three four five\nthird\none two three four five\n", (4, 0)),
        // Characterwise text that spans lines: the cursor goes to its start.
        (A, "wy2$jp", "one two three four five\nsecontwo three four five\nsecond (a, b) lined (a, b) line\nthird\n", (1, 5)),
        (A, "wy2$P", "one two three four five\nsecond (a, b) linetwo three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "vjyjp", "one two three four five\nsone two three four five\nsecond (a, b) line\nthird\n", (1, 1)),
        // `ge` in the first word goes to the start of the buffer.
        (A, "wlge", "one two three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "wdge.", "o three four five\nsecond (a, b) line\nthird\n", (0, 0)),
    ]);
}

#[test]
fn visual_motions_puts_numbers_and_ex_commands() {
    assert_matches_nvim(&[
        // Visual mode takes the Normal-mode motions it used to ignore.
        (A, "wv^d", "wo three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (B, "jwwv^d", "fn main() {\n     = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        (A, "vWd", "wo three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wwvBd", "one hree four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "v3Ed", " four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "v5|d", "wo three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "v+d", "econd (a, b) line\nthird\n", (0, 0)),
        (B, "vMd", "\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (B, "5jv)d", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\necond sentence.  Third one? Yes.\n", (5, 0)),
        // `M` is the middle of the lines shown.
        (B, "M", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (3, 0)),
        (D, "GM", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", (4, 0)),
        // <C-a> and <C-x> use the first number after the cursor.
        (C, "5j<C-a>", "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 13 0x1f -7\n", (5, 16)),
        (C, "5j5<C-x>", "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 7 0x1f -7\n", (5, 15)),
        (C, "5jfx<C-a>", "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x20 -7\n", (5, 21)),
        (C, "5jf-<C-a>", "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 13 0x1f -7\n", (5, 16)),
        (C, "5j<C-a>.", "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 14 0x1f -7\n", (5, 16)),
        // Visual `<` and `=` leave the cursor on the first line.
        (A, "Vjj<", "one two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (B, "jjVk>", "fn main() {\n        let x = foo(bar, \"baz qux\");\n        if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 8)),
        (B, "jvj=", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        // A block is put with the cursor at its top left corner.
        (A, "<C-v>jly$p", "one two three four fiveon\nsecond (a, b) line     se\nthird\n", (0, 23)),
        (A, "<C-v>jlyP", "onone two three four five\nsesecond (a, b) line\nthird\n", (0, 0)),
        (A, "<C-v>jlyp.", "ooonnne two three four five\nssseeecond (a, b) line\nthird\n", (0, 2)),
        // :put, :> and :<
        (A, "yy:pu<CR>", "one two three four five\none two three four five\nsecond (a, b) line\nthird\n", (1, 0)),
        (A, "yy:pu!<CR>", "one two three four five\none two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "yy:0pu<CR>", "one two three four five\none two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "yiw:$pu<CR>", "one two three four five\nsecond (a, b) line\nthird\none\n", (3, 0)),
        (A, "\"ayiwj:pu a<CR>", "one two three four five\nsecond (a, b) line\none\nthird\n", (2, 0)),
        (D, ":2,4><CR>", "a\n    b\n    c\n    d\ne\nf\ng\nh\ni\nj\n", (3, 4)),
        (D, ":2,4>>><CR>", "a\n            b\n            c\n            d\ne\nf\ng\nh\ni\nj\n", (3, 12)),
        (A, ":>|><CR>", "        one two three four five\nsecond (a, b) line\nthird\n", (0, 8)),
        // <C-r> in the command line and in a search.
        (A, "wyiw:s/<C-r>0/X/<CR>", "one X three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "w:s/<C-r><C-w>/X/<CR>", "one X three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "jf(:s/<C-r><C-a>/X/<CR>", "one two three four five\nsecond X b) line\nthird\n", (1, 0)),
        (A, "wyiwgg/<C-r>0<CR>", "one two three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        // a" takes the blanks after the quotes, or else those before them.
        (B, "jf\"da\"", "fn main() {\n    let x = foo(bar,);\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 20)),
        (E, "jjda'", "foo.bar(baz[1], {k: v});\n<div class=\"x\">text</div>\n`tick` \"dq\"\n", (2, 0)),
        (E, "jjf\"da\"", "foo.bar(baz[1], {k: v});\n<div class=\"x\">text</div>\n'single' `tick`\n", (2, 14)),
        (E, "jf\"ca\"X<Esc>", "foo.bar(baz[1], {k: v});\n<div class=X>text</div>\n'single' `tick` \"dq\"\n", (1, 11)),
    ]);
}

#[test]
fn sentences() {
    assert_matches_nvim(&[
        // Sentence motions: the stops of ( and ).
        (F, ")", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "))))", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ")))))", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 15)),
        (F, "))))))", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (3, 0)),
        (F, ")))))))", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (5, 0)),
        (F, "))))))))))", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (6, 12)),
        (F, "3)", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 40)),
        (F, "G$)", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (6, 21)),
        (F, "G$(", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (6, 12)),
        (F, "G$(((((", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (4, 0)),
        (F, "G$((((((", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 15)),
        (F, "6G(", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (4, 0)),
        (F, "5G)", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (5, 0)),
        (F, "wwww(", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "f?l)", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 40)),
        (F, "G3(", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (5, 0)),
        (B, ")", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (4, 0)),
        (B, "G(", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (5, 0)),
        // Operators over sentence motions.
        (F, "fSd)", "First one. Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "fSld(", "First one. econd one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "fSc)X<Esc>", "First one. XThird (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "jd)", "First one. Second one!  Third (really?) yes.\nEnd of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, "fSv)d", "First one. hird (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        // is: the sentence with its punctuation, or the blanks the cursor is on.
        (F, "dis", " Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, "f!dis", "First one.   Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "f!ldis", "First one. Second one!Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 22)),
        (F, "$dis", "First one. Second one!  Third (really?) \nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 39)),
        (F, "jdis", "First one. Second one!  Third (really?) yes.\n End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, "jj$dis", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. \n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 14)),
        (F, "6G$dis", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\"  x.y is not\n", (5, 31)),
        (F, "fScisX<Esc>", "First one. X  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "fSvis<Esc>", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 21)),
        (B, "5jdis", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nSecond sentence.  Third one? Yes.\n", (5, 0)),
        // as: with the blanks after it, else the blanks before it.
        (F, "das", "Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, "f!ldas", "First one. Second one! yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 22)),
        (F, "$das", "First one. Second one!  Third (really?)\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 38)),
        (F, "jdas", "First one. Second one!  Third (really?) yes.\nEnd of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, "jj$das", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 13)),
        (F, "6GfLdas", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Done\n  indented. x.y is not\n", (5, 16)),
        (F, "7G$das", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented.\n", (6, 10)),
        (F, "fSvas<Esc>", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 23)),
        (F, "fSdas.", "First one. yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (B, "5jdas", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nSecond sentence.  Third one? Yes.\n", (5, 0)),
        (B, "6j$das", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one?\n", (6, 27)),
    ]);
}

#[test]
fn visual_objects_extend_the_selection() {
    assert_matches_nvim(&[
        // In Visual mode a count, or the object again, extends the selection.
        (A, "wv2awd", "one four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "viwiwd", "two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wvawawawd", "one five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "v3iwd", " three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (B, "vipipd", "last paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (B, "vapapd", "\n", (0, 0)),
        (B, "vipipipd", "\n", (0, 0)),
        (B, "v2apd", "\n", (0, 0)),
        (F, "fSvasasd", "First one. yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (F, "fSvisisd", "First one. Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 11)),
        (A, "vjawd", "(a, b) line\nthird\n", (0, 0)),
    ]);
}

#[test]
fn motions_tab_char_and_around_word_parity() {
    // Every case below was verified against `nvim --clean --headless -u NONE` (v0.12.6).
    assert_matches_nvim(&[
        // r<Tab> and f<Tab>/t<Tab>/F<Tab>/T<Tab>
        ("hello\n", "r<Tab>", "\tello\n", (0, 0)),
        ("a\tb\tc\n", "f<Tab>", "a\tb\tc\n", (0, 1)),
        ("a\tb\tc\n", "2f<Tab>", "a\tb\tc\n", (0, 3)),
        ("a\tb\tc\n", "$F<Tab>", "a\tb\tc\n", (0, 3)),
        ("a\tb\tc\n", "t<Tab>", "a\tb\tc\n", (0, 0)),
        ("a\tb\tc\n", "$T<Tab>", "a\tb\tc\n", (0, 4)),
        // {count}% percentage jump (1..=100) and >100 no-op
        (D, "50%", D, (4, 0)),
        (D, "1%", D, (0, 0)),
        (D, "100%", D, (9, 0)),
        (D, "3j101%", D, (3, 0)),
        (
            "  a\n  b\n  c\n  d\n",
            "50%",
            "  a\n  b\n  c\n  d\n",
            (1, 2),
        ),
        // {count}g_
        (
            "  abc  \n  defg  \n  hi  \n",
            "g_",
            "  abc  \n  defg  \n  hi  \n",
            (0, 4),
        ),
        (
            "  abc  \n  defg  \n  hi  \n",
            "2g_",
            "  abc  \n  defg  \n  hi  \n",
            (1, 5),
        ),
        (
            "  abc  \n  defg  \n  hi  \n",
            "9g_",
            "  abc  \n  defg  \n  hi  \n",
            (2, 3),
        ),
        // gM and {count}gM (display-width percentage of line)
        ("hello world\n", "gM", "hello world\n", (0, 5)),
        ("abcdef\n", "gM", "abcdef\n", (0, 3)),
        ("abcde\n", "gM", "abcde\n", (0, 2)),
        ("a世bcde\n", "gM", "a世bcde\n", (0, 2)),
        ("0123456789\n", "25gM", "0123456789\n", (0, 2)),
        ("0123456789\n", "50gM", "0123456789\n", (0, 5)),
        ("0123456789\n", "100gM", "0123456789\n", (0, 9)),
        // go and {count}go (1-based byte offset)
        ("a世b\ncde\n", "go", "a世b\ncde\n", (0, 0)),
        ("a世b\ncde\n", "2go", "a世b\ncde\n", (0, 1)),
        ("a世b\ncde\n", "4go", "a世b\ncde\n", (0, 1)),
        ("a世b\ncde\n", "5go", "a世b\ncde\n", (0, 2)),
        ("a世b\ncde\n", "6go", "a世b\ncde\n", (0, 2)),
        ("a世b\ncde\n", "7go", "a世b\ncde\n", (1, 0)),
        ("a世b\ncde\n", "99go", "a世b\ncde\n", (1, 2)),
        ("abc\n\ndef\n", "4go", "abc\n\ndef\n", (0, 2)),
        ("abc\n\ndef\n", "5go", "abc\n\ndef\n", (1, 0)),
        ("abc\n\ndef\n", "6go", "abc\n\ndef\n", (2, 0)),
        // Normal-mode <CR> and {count}<CR>
        (
            "  one\n  two\n  three\n",
            "<CR>",
            "  one\n  two\n  three\n",
            (1, 2),
        ),
        (
            "  one\n  two\n  three\n",
            "2<CR>",
            "  one\n  two\n  three\n",
            (2, 2),
        ),
        // aw / aW parity on whitespace, punctuation, and trailing spaces
        ("  foo   \n", "lldaw", "  \n", (0, 1)),
        ("foo   \n", "daw", "\n", (0, 0)),
        ("foo   \n", "4ldaw", "foo   \n", (0, 4)),
        ("foo   \nbar\n", "4ldaw", "foo\n", (0, 2)),
        ("  foo bar\n", "daw", " bar\n", (0, 0)),
        ("foo   bar\n", "4ldaw", "foo\n", (0, 2)),
        ("foo =bar\n", "4ldaw", "foobar\n", (0, 3)),
        ("foo= bar\n", "3ldaw", "foobar\n", (0, 3)),
        ("foo(bar)\n", "3ldaw", "foobar)\n", (0, 3)),
        ("(foo)\n", "ldaw", "()\n", (0, 1)),
        ("   \n", "ldaw", "   \n", (0, 1)),
        ("  foo.bar   \n", "lldaW", "  \n", (0, 1)),
        ("  foo.bar baz\n", "daW", " baz\n", (0, 0)),
        ("foo.bar   \n", "8ldaW", "foo.bar   \n", (0, 8)),
        ("foo.bar   \nbaz\n", "8ldaW", "foo.bar\n", (0, 6)),
    ]);
}

#[test]
fn counted_prev_tab_switches_multiple_tabs() {
    let mut test = EditorTest::new("tab0\n");
    test.keys(":tabnew<CR>:tabnew<CR>:tabnew<CR>");
    assert_eq!(test.editor.current_tab_index(), 3);
    test.keys("2gT");
    assert_eq!(test.editor.current_tab_index(), 1);
}

#[test]
fn unified_operator_motion_and_repeat_parity() {
    // Verified against `nvim --clean --noplugin` via `tools/nvim_parity.py`.
    assert_matches_nvim(&[
        // Delete motions + `.` repeat
        (A, "dw.", "three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "d2w.", "five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "dW.", "three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "de.", " three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "dE.", " three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wwdb.", "three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wwdB.", "three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "w$dh.", "one two three four fe\nsecond (a, b) line\nthird\n", (0, 20)),
        (A, "dl.", "e two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "d3l.", "o three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wd0.", "two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "wd^", "two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (
            B,
            "jwwd^.",
            "fn main() {\n    x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (1, 4),
        ),
        (A, "wd$.", "one\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "wD.", "one\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "dj.", "third\n", (0, 0)),
        (A, "Gdk.", "one two three four five\n", (0, 0)),
        (B, "d}.", "\n", (0, 0)),
        (B, "Gd{.", "Second sentence.  Third one? Yes.\n", (0, 0)),
        // Edge cases: EOF / empty line / column 0
        (D, "Gde", "a\nb\nc\nd\ne\nf\ng\nh\ni\n\n", (9, 0)),
        (D, "GceX<Esc>", "a\nb\nc\nd\ne\nf\ng\nh\ni\nX\n", (9, 0)),
        (
            C,
            "jdl",
            "alpha\n\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n",
            (1, 0),
        ),
        (
            C,
            "jclX<Esc>",
            "alpha\nX\n\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n",
            (1, 0),
        ),
        (A, "dh", "one two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "chX<Esc>", "Xone two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "d0", "one two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "c0X<Esc>", "Xone two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "d^", "one two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "c^X<Esc>", "Xone two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        // Change motions + `.` repeat
        (A, "cwX<Esc>w.", "X X three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "c2wX<Esc>j.", "X three four five\nXa, b) line\nthird\n", (1, 0)),
        (A, "cWX<Esc>w.", "X X three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "ceX<Esc>w.", "X X three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "cEX<Esc>w.", "X X three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "wwcbX<Esc>w.", "one Xfour five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "wwcBX<Esc>w.", "one Xfour five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "clX<Esc>l.", "XXe two three four five\nsecond (a, b) line\nthird\n", (0, 1)),
        (A, "wchX<Esc>w.", "oneXtwoXthree four five\nsecond (a, b) line\nthird\n", (0, 7)),
        (A, "wc0X<Esc>jww.", "Xtwo three four five\nXa, b) line\nthird\n", (1, 0)),
        (
            B,
            "jwwc^X<Esc>jw.",
            "fn main() {\n    Xx = foo(bar, \"baz qux\");\n    Xx { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (2, 4),
        ),
        (A, "wc$X<Esc>j.", "one X\nsecoX\nthird\n", (1, 4)),
        (A, "wCX<Esc>j.", "one X\nsecoX\nthird\n", (1, 4)),
        (D, "cjX<Esc>j.", "X\nX\ne\nf\ng\nh\ni\nj\n", (1, 0)),
        (D, "GckX<Esc>k.", "a\nb\nc\nd\ne\nf\nX\nX\n", (6, 0)),
        (
            C,
            "4j0cwX<Esc>",
            "alpha\n\n\nbeta gamma\nXdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n",
            (4, 0),
        ),
        // Yank motions (cursor placement + register contents via p/P)
        (A, "ywP", "one one two three four five\nsecond (a, b) line\nthird\n", (0, 3)),
        (A, "yWP", "one one two three four five\nsecond (a, b) line\nthird\n", (0, 3)),
        (A, "yeP", "oneone two three four five\nsecond (a, b) line\nthird\n", (0, 2)),
        (A, "wwybP", "one two two three four five\nsecond (a, b) line\nthird\n", (0, 7)),
        (A, "y$p", "oone two three four fivene two three four five\nsecond (a, b) line\nthird\n", (0, 23)),
        (
            A,
            "yjP",
            "one two three four five\nsecond (a, b) line\none two three four five\nsecond (a, b) line\nthird\n",
            (0, 0),
        ),
        (
            A,
            "jykP",
            "one two three four five\nsecond (a, b) line\none two three four five\nsecond (a, b) line\nthird\n",
            (0, 0),
        ),
        (
            B,
            "y}GP",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nfn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\nSecond sentence.  Third one? Yes.\n",
            (6, 0),
        ),
        (
            B,
            "Gy{ggP",
            "\nlast paragraph here.\nfn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 0),
        ),
        // Case operators + `.` repeat (including no-op updates)
        (A, "gUw.", "ONE two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "gUww.", "ONE TWO three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "gUew.", "ONE TWO three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "gU$j.", "ONE TWO THREE FOUR FIVE\nSECOND (A, B) LINE\nthird\n", (1, 0)),
        (A, "g~wj.", "ONE two three four five\nSECOND (a, b) line\nthird\n", (1, 0)),
        (A, "g~ej.", "ONE two three four five\nSECOND (a, b) line\nthird\n", (1, 0)),
        (A, "g~$j.", "ONE TWO THREE FOUR FIVE\nSECOND (A, B) LINE\nthird\n", (1, 0)),
        (A, "gUwgUww.", "ONE TWO three four five\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "gU$0guww.", "one two THREE FOUR FIVE\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "gU$0guew.", "one two THREE FOUR FIVE\nsecond (a, b) line\nthird\n", (0, 4)),
        (A, "gU$0jgu$k.", "one two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        // Indent / dedent / auto-indent motions + `.` repeat
        (
            B,
            ">j.",
            "        fn main() {\n            let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 8),
        ),
        (
            B,
            "jj>k.",
            "    fn main() {\n            let x = foo(bar, \"baz qux\");\n        if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 4),
        ),
        (
            B,
            "j>j<k.",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n        if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 0),
        ),
        (
            B,
            "j=j.",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (1, 4),
        ),
        (
            B,
            "jj=k.",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 0),
        ),
        // G / gg / f / t / F / T / mark motions + operators + dot-repeat
        (D, "5GdG", "a\nb\nc\nd\n", (3, 0)),
        (D, "5Gdgg", "f\ng\nh\ni\nj\n", (0, 0)),
        (D, "8GdG2G3.", "a\nd\ne\nf\ng\n", (1, 0)),
        (D, "8Gdgg2G3.", "i\n", (0, 0)),
        (D, "5GcGX<Esc>2G.", "a\nX\n", (1, 0)),
        (D, "3GcggX<Esc>3G.", "X\nf\ng\nh\ni\nj\n", (0, 0)),
        (D, "5Gyggp", "a\na\nb\nc\nd\ne\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", (1, 0)),
        (D, "5Gy2ggp", "a\nb\nb\nc\nd\ne\nc\nd\ne\nf\ng\nh\ni\nj\n", (2, 0)),
        (D, "5G2yGp", "a\nb\nb\nc\nd\ne\nc\nd\ne\nf\ng\nh\ni\nj\n", (2, 0)),
        (D, "5G>G.", "a\nb\nc\nd\n        e\n        f\n        g\n        h\n        i\n        j\n", (4, 8)),
        (D, "3G>gg.", "        a\n    b\n    c\nd\ne\nf\ng\nh\ni\nj\n", (0, 8)),
        (
            B,
            "j=G",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (1, 4),
        ),
        (
            B,
            "G=gg",
            "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n",
            (0, 0),
        ),
        (A, "GgUgg", "ONE TWO THREE FOUR FIVE\nSECOND (A, B) LINE\nTHIRD\n", (0, 0)),
        (A, "jgUG", "one two three four five\nSECOND (A, B) LINE\nTHIRD\n", (1, 0)),
        (A, "dfo.", "ur five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "dto.", "our five\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "$dFo.", "one twe\nsecond (a, b) line\nthird\n", (0, 6)),
        (A, "$dTo.", "one two three foe\nsecond (a, b) line\nthird\n", (0, 16)),
        (A, "cfoX<Esc>j.", "X three four five\nXnd (a, b) line\nthird\n", (1, 0)),
        (A, "ctoX<Esc>j.", "Xo three four five\nXond (a, b) line\nthird\n", (1, 0)),
        (A, "gUfoj.", "ONE TWO three four five\nSECOnd (a, b) line\nthird\n", (1, 0)),
        (A, "$gUFoj.", "one two three fOUR FIVe\nsecOND (A, B) Line\nthird\n", (1, 3)),
        (A, "g~foj.", "ONE TWO three four five\nSECOnd (a, b) line\nthird\n", (1, 0)),
        (D, "2Gma5Gd'a", "a\nf\ng\nh\ni\nj\n", (1, 0)),
        (D, "2Gma5Gy'ap", "a\nb\nb\nc\nd\ne\nc\nd\ne\nf\ng\nh\ni\nj\n", (2, 0)),
        (A, "3lma$d`a", "onee\nsecond (a, b) line\nthird\n", (0, 3)),
    ]);
}

#[test]
fn joins_visual_g_commands_and_line_range_ex_commands() {
    assert_matches_nvim(&[
        // `J` puts no space after an empty line or before `)`; `gJ` keeps the indent.
        (C, "j3J", "alpha\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n", (1, 0)),
        (C, "jJJ", "alpha\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n", (1, 0)),
        (A, "jf)i<CR><Esc>kJ", "one two three four five\nsecond (a, b) line\nthird\n", (1, 12)),
        (B, "gJ", "fn main() {    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 11)),
        (B, "j3gJ", "fn main() {\n    let x = foo(bar, \"baz qux\");    if x { y(); }}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 49)),
        // Visual `J` and `gJ` join the selected lines and leave the cursor at the last seam.
        (A, "VJ", "one two three four five second (a, b) line\nthird\n", (0, 23)),
        (C, "VGJ", "alpha beta gamma delta  epsilon zeta-eta_theta 12 0x1f -7\n", (0, 31)),
        (A, "vjgJ", "one two three four fivesecond (a, b) line\nthird\n", (0, 23)),
        (B, "jVjgJ", "fn main() {\n    let x = foo(bar, \"baz qux\");    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 32)),
        (C, "jVjjJ", "alpha\nbeta gamma\n\tdelta  epsilon\nzeta-eta_theta 12 0x1f -7\n", (1, 0)),
        // In Visual mode `ge`, `gE` and `g_` are motions; an unknown key after `g` does nothing.
        (A, "wwvged", "one twhree four five\nsecond (a, b) line\nthird\n", (0, 6)),
        (A, "wwvgEd", "one twhree four five\nsecond (a, b) line\nthird\n", (0, 6)),
        (A, "$vg_d", "one two three four fiv\nsecond (a, b) line\nthird\n", (0, 21)),
        (A, "v$g_d", "\nsecond (a, b) line\nthird\n", (0, 0)),
        (A, "vlgcx", "e two three four five\nsecond (a, b) line\nthird\n", (0, 0)),
        // `:t`, `:m` and a bare line number go to the first non-blank.
        (B, ":2t.<CR>", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        (B, ":2m0<CR>", "    let x = foo(bar, \"baz qux\");\nfn main() {\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 4)),
        (B, ":3m$<CR>", "fn main() {\n    let x = foo(bar, \"baz qux\");\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n    if x { y(); }\n", (6, 4)),
        (B, ":2<CR>", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        (B, "$:3<CR>", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (2, 4)),
        // `:left`, `:center` and `:right` set the indent; the cursor stays on its line.
        (B, ":2le 2<CR>", "fn main() {\n  let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (B, "G:1,2le<CR>", "fn main() {\nlet x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (6, 0)),
        (B, "jw:le<CR>", "fn main() {\nlet x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 0)),
        (B, ":3ce 20<CR>", "fn main() {\n    let x = foo(bar, \"baz qux\");\n   if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (B, "jj:2,3ce 60<CR>", "fn main() {\n                let x = foo(bar, \"baz qux\");\n                       if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (2, 23)),
        (B, ":2,3ri 40<CR>", "fn main() {\n            let x = foo(bar, \"baz qux\");\n                           if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (A, ":%ri 30<CR>", "       one two three four five\n            second (a, b) line\n                         third\n", (0, 7)),
        // `:k` and `:mark` set a mark on the first non-blank of the line.
        (D, ":2ka<CR>G:'ad<CR>", "a\nc\nd\ne\nf\ng\nh\ni\nj\n", (1, 0)),
        (D, ":3k b<CR>Gd'b", "a\nb\n", (1, 0)),
        (B, ":2mark c<CR>G`cx", "fn main() {\n    et x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (1, 4)),
        // `:s`, `:&`, `:~`, `&` and `g&` repeat the last substitution.
        (A, ":s/o/0/g<CR>j:s<CR>", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/g<CR>j:&&<CR>", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/<CR>j:&<CR>", "0ne two three four five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/g<CR>:%&&<CR>", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/g<CR>j&", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/g<CR>jg&", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/<CR>/e<CR>:%~<CR>", "0n0 two three four five\ns0cond (a, b) line\nthird\n", (1, 0)),
        (A, ":s/o/0/<CR>u:%s g<CR>", "0ne tw0 three f0ur five\nsec0nd (a, b) line\nthird\n", (1, 0)),
        // `]p` and `[p` put lines with the indent of the cursor line.
        (B, "jyyjj]p", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\nlet x = foo(bar, \"baz qux\");\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (4, 0)),
        (B, "jyyjj[p", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\nlet x = foo(bar, \"baz qux\");\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (3, 0)),
        (B, "yyj]p", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    fn main() {\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (2, 4)),
        (B, "jyjG]p", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\nlet x = foo(bar, \"baz qux\");\nif x { y(); }\n", (7, 0)),
        (B, "jyjgg[p", "let x = foo(bar, \"baz qux\");\nif x { y(); }\nfn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (0, 0)),
        (A, "yiwj]p", "one two three four five\nsoneecond (a, b) line\nthird\n", (1, 3)),
        (B, "jyyG]P", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nlet x = foo(bar, \"baz qux\");\nSecond sentence.  Third one? Yes.\n", (6, 0)),
        // `<CR>` before a closing bracket that has text before it moves only the bracket down.
        (B, "jf)i<CR><Esc>", "fn main() {\n    let x = foo(bar, \"baz qux\"\n    );\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (2, 3)),
        (A, "jf)i<CR><Esc>", "one two three four five\nsecond (a, b\n) line\nthird\n", (2, 0)),
        (E, "f]i<CR>x<Esc>", "foo.bar(baz[1\nx], {k: v});\n<div class=\"x\">text</div>\n'single' `tick` \"dq\"\n", (1, 0)),
        // `<C-e>` and `<C-y>` leave the cursor alone when nothing scrolls; `<C-f>` reaches the last line.
        // (`<C-f>` from line 1 needs nvim's 24 rows: see ctrl_e_y_scroll_test.rs.)
        (D, "5G<C-e>", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", (4, 0)),
        (D, "G<C-y>", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", (9, 0)),
        (D, "5G<C-f>", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", (9, 0)),
    ]);
}

// nvim wraps at 'textwidth'. ovim wraps at 'textwidth' too, up to 80 columns.
#[test]
fn gq_reflows_lines_to_the_text_width() {
    assert_matches_nvim(&[
        (F, ":set tw=30<CR>gqip", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>gqq", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqj", "First one. Second one!  Third\n(really?) yes. Wraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqG", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\"\nDone indented. x.y is not\n", (6, 0)),
        (F, ":set tw=30<CR>Vjgq", "First one. Second one!  Third\n(really?) yes. Wraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqgq", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>2gqq", "First one. Second one!  Third\n(really?) yes. Wraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqap", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (4, 0)),
        (F, ":set tw=30<CR>Ggqgg", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\"\nDone indented. x.y is not\n", (6, 0)),
        (F, ":set tw=30<CR>gqipu", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, ":set tw=30<CR>gqqj.", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>gqip}j.", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (4, 0)),
        (F, ":set tw=20<CR>gggqG", "First one. Second\none!  Third\n(really?) yes. Wraps\nonto the next line.\nEnd of para.\n\n\nNew para here.  Last\n\"quoted.\" Done\nindented. x.y is not\n", (9, 0)),
        (F, ":set tw=30<CR>gq}", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (3, 0)),
        (F, ":set tw=30<CR>jgqk", "First one. Second one!  Third\n(really?) yes. Wraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqx", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, ":set tw=30<CR>gqiw", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>Gkgqq", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\"\nDone\n  indented. x.y is not\n", (6, 0)),
        (F, ":set tw=30<CR>vipgq", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (B, ":set tw=30<CR>jgqq", "fn main() {\n    let x = foo(bar, \"baz\n    qux\");\n    if x { y(); }\n}\n\nlast paragraph here.\nSecond sentence.  Third one? Yes.\n", (2, 4)),
        (B, ":set tw=30<CR>gqG", "fn main() { let x = foo(bar,\n\"baz qux\"); if x { y(); } }\n\nlast paragraph here. Second\nsentence.  Third one? Yes.\n", (4, 0)),
        (B, ":set tw=30<CR>5jgqip", "fn main() {\n    let x = foo(bar, \"baz qux\");\n    if x { y(); }\n}\n\nlast paragraph here. Second\nsentence.  Third one? Yes.\n", (6, 0)),
        (A, ":set tw=20<CR>gqq", "one two three four\nfive\nsecond (a, b) line\nthird\n", (1, 0)),
        (A, ":set tw=20<CR>gqGgg.", "one two three four\nfive second (a, b)\nline third\n", (2, 0)),
        (C, ":set tw=20<CR>gqG", "alpha\n\n\nbeta gamma delta\nepsilon\nzeta-eta_theta 12\n0x1f -7\n", (6, 0)),
        (E, ":set tw=20<CR>gqG", "foo.bar(baz[1], {k:\nv}); <div\nclass=\"x\">text</div>\n'single' `tick` \"dq\"\n", (3, 0)),
        (F, ":set tw=30<CR>gqw", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gq$", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gq/Wraps<CR>", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>gq2}", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\"\nDone indented. x.y is not\n", (6, 0)),
        (F, ":set tw=30<CR>jgq{", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>gqgg", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>Vgq", "First one. Second one!  Third\n(really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (1, 0)),
        (F, ":set tw=30<CR>gqqu", "First one. Second one!  Third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, ":set tw=30<CR>gqipgg.", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>3gqq", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (2, 0)),
        (F, ":set tw=30<CR>gq3j", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (3, 0)),
        (F, ":set tw=30<CR>Gvggogq", "First one. Second one!  Third\n(really?) yes. Wraps onto the\nnext line. End of para.\n\n\nNew para here.  Last \"quoted.\"\nDone indented. x.y is not\n", (6, 0)),
    ]);
}

#[test]
fn doubled_case_operators_have_a_long_form() {
    assert_matches_nvim(&[
        (F, "gugu", "first one. second one!  third (really?) yes.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, "gUgU", "FIRST ONE. SECOND ONE!  THIRD (REALLY?) YES.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, "g~g~", "fIRST ONE. sECOND ONE!  tHIRD (REALLY?) YES.\nWraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
        (F, "2gugu", "first one. second one!  third (really?) yes.\nwraps onto\nthe next line. End of para.\n\n\nNew para here.  Last \"quoted.\" Done\n  indented. x.y is not\n", (0, 0)),
    ]);
}
