use kirin_spill::TextRetention;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn byte_retention_matches_scalar_sequence_model(chars in proptest::collection::vec(any::<char>(),0..250), cap in 0usize..512) {
        let text:String=chars.iter().collect();
        let result=TextRetention::try_new(&text,cap).unwrap();
        if text.len()<=cap {prop_assert_eq!(result.head(),text);prop_assert_eq!(result.tail(),"");prop_assert_eq!(result.omitted_bytes(),0);}
        else {
            // Independent, scalar-wise greedy model; no byte boundary arithmetic.
            let mut head=String::new();
            for ch in &chars { if head.len()+ch.len_utf8()>cap.div_ceil(2) {break;} head.push(*ch); }
            let consumed=head.chars().count();
            let mut reverse=vec![];let mut bytes=0;
            for ch in chars[consumed..].iter().rev() { if bytes+ch.len_utf8()>cap/2 {break;} bytes+=ch.len_utf8();reverse.push(*ch); }
            let tail:String=reverse.into_iter().rev().collect();
            prop_assert_eq!(result.head(),head.as_str());prop_assert_eq!(result.tail(),tail.as_str());
            prop_assert_eq!(result.omitted_bytes(),text.len()-head.len()-tail.len());
            prop_assert!(head.len()+tail.len()<=cap);
        }
    }
}

#[test]
fn pinned_byte_pricing_cases() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/deepseek_text_retention.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let text = case["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["text"].as_str().unwrap())
            .collect::<String>();
        let got = TextRetention::try_new(&text, case["budget"].as_u64().unwrap() as usize).unwrap();
        assert_eq!(got.head(), case["head"].as_str().unwrap(), "{case}");
        assert_eq!(got.tail(), case["tail"].as_str().unwrap(), "{case}");
        assert_eq!(
            got.omitted_bytes(),
            case["omitted_bytes"].as_u64().unwrap() as usize,
            "{case}"
        );
    }
}
