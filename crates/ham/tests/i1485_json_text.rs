//! Issue 1485: a test compares the JSON output of a compiled binary as parsed values, because member order is not part of any
//! `--json` contract. A cargo build of another package set relinks `<target>/debug/ham` with serde_json's `preserve_order` on or
//! off, so the same command prints its members in another order. These tests hold
//! the helper `support::assert_same_json_doc`: the members of an object in any order are the same document; every other difference
//! (a value, a member, an array's order, the form of a number, the text not being JSON, the lines, the last line end and a carriage
//! return before a line feed) is not.
//! Each pair is two literal strings, so the tests hold whichever serde_json features the build has.

use crate::support::assert_same_json_doc;

#[test]
fn i1485_the_members_of_an_object_in_another_order_are_the_same_document() {
    assert_same_json_doc(
        "{\"runs\":[{\"runId\":\"r1\",\"target\":{\"mode\":\"s3-only\",\"repo\":null}}],\"next\":1}\n",
        "{\"next\":1,\"runs\":[{\"target\":{\"repo\":null,\"mode\":\"s3-only\"},\"runId\":\"r1\"}]}\n",
        "reordered",
    );
}

#[test]
fn i1485_the_same_text_is_the_same_document() {
    assert_same_json_doc(
        "{\"a\":[1,2.5,\"x\",true,null]}\n",
        "{\"a\":[1,2.5,\"x\",true,null]}\n",
        "same",
    );
    // A document on several lines matches the same lines.
    assert_same_json_doc(
        "{\n  \"a\": 1,\n  \"b\": 2\n}\n",
        "{\n  \"b\": 2,\n  \"a\": 1\n}\n",
        "pretty",
    );
}

#[test]
#[should_panic(expected = "changed value: the JSON values differ at $.runs[0].status")]
fn i1485_a_changed_value_is_another_document() {
    assert_same_json_doc(
        "{\"runs\":[{\"runId\":\"r1\",\"status\":\"active\"}]}\n",
        "{\"runs\":[{\"status\":\"done\",\"runId\":\"r1\"}]}\n",
        "changed value",
    );
}

#[test]
#[should_panic(
    expected = "missing member: the JSON values differ at $.b: the actual object has no member b"
)]
fn i1485_a_missing_member_is_another_document() {
    assert_same_json_doc("{\"a\":1}\n", "{\"b\":2,\"a\":1}\n", "missing member");
}

#[test]
#[should_panic(
    expected = "extra member: the JSON values differ at $.b: the expected object has no member b"
)]
fn i1485_an_extra_member_is_another_document() {
    assert_same_json_doc("{\"b\":2,\"a\":1}\n", "{\"a\":1}\n", "extra member");
}

#[test]
#[should_panic(expected = "array order: the JSON values differ at $.a[0]")]
fn i1485_an_array_in_another_order_is_another_document() {
    assert_same_json_doc("{\"a\":[1,2]}\n", "{\"a\":[2,1]}\n", "array order");
}

#[test]
#[should_panic(expected = "number form: the JSON values differ at $.n: actual 1, expected 1.0")]
fn i1485_one_is_not_one_point_zero() {
    assert_same_json_doc("{\"n\":1}\n", "{\"n\":1.0}\n", "number form");
}

#[test]
#[should_panic(expected = "bad actual: the actual text is not one JSON document")]
fn i1485_actual_text_that_is_no_json_is_refused() {
    assert_same_json_doc("{\"a\":1}{\"a\":1}\n", "{\"a\":1}\n", "bad actual");
}

#[test]
#[should_panic(expected = "bad expected: the expected text is not one JSON document")]
fn i1485_expected_text_that_is_no_json_is_refused() {
    assert_same_json_doc("{\"a\":1}\n", "run r1 active\n", "bad expected");
}

#[test]
#[should_panic(
    expected = "no line end: the framing differs: actual 1 line(s), ends with a line end: no; expected 1 line(s), ends with a line end: yes"
)]
fn i1485_a_missing_trailing_newline_is_another_framing() {
    assert_same_json_doc("{\"a\":1}", "{\"a\":1}\n", "no line end");
}

#[test]
#[should_panic(
    expected = "carriage return: the framing differs: actual 1 line(s), ends with a line end: yes; expected 1 line(s), ends with a line end: yes (line ends: actual CRLF, expected LF)"
)]
fn i1485_a_crlf_line_end_is_another_framing() {
    assert_same_json_doc("{\"a\":1}\r\n", "{\"a\":1}\n", "carriage return");
}

#[test]
#[should_panic(
    expected = "two lines: the framing differs: actual 2 line(s), ends with a line end: yes; expected 1 line(s), ends with a line end: yes"
)]
fn i1485_a_document_on_two_lines_is_not_the_document_on_one() {
    assert_same_json_doc("{\"a\":1,\n\"b\":2}\n", "{\"b\":2,\"a\":1}\n", "two lines");
}
