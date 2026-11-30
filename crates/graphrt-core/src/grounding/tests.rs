use super::*;

const LAUNDRY: &str = "A chatbot for my laundry shop: prices are 8k per kg, express 15k per kg, pickup between 9 and 18. If a \
     customer is upset, hand the chat to me.";
const BAKERY: &str = "Answer customer questions for my bakery about opening hours (8 to 17, closed Sunday) and cake \
                      prices (brownies 50k, cheesecake 120k). Hand over to me for custom orders.";

fn laundry(message: &str) -> Sources {
    Sources::new().fact(LAUNDRY).customer(message)
}

#[test]
fn a_reply_the_facts_hold_goes_out_as_written() {
    let checked = check("Our express laundry service costs 15k per kg.", &laundry("How much is express?"));
    assert_eq!(checked.text.as_deref(), Some("Our express laundry service costs 15k per kg."));
    assert!(checked.is_whole());
    let checked = check("Hello! How can I help you today?", &laundry("hi"));
    assert_eq!(checked.text.as_deref(), Some("Hello! How can I help you today?"));
}

#[test]
fn a_currency_the_facts_never_name_is_taken_out() {
    let checked = check("Express is $15k per kg.", &laundry("How much is express laundry?"));
    assert_eq!(checked.text.as_deref(), Some("Express is 15k per kg."));
}

#[test]
fn a_made_up_claim_is_left_out_and_the_facts_stay() {
    let checked =
        check("Express laundry is 15k per kg. We also offer free delivery!", &laundry("How much is express laundry?"));
    assert_eq!(checked.text.as_deref(), Some("Express laundry is 15k per kg."));
    assert_eq!(checked.unsupported.len(), 1);
    assert_eq!(checked.unsupported[0].reason, Reason::Words(vec!["free".into(), "delivery".into()]));
}

#[test]
fn a_reply_without_a_fact_left_is_not_sent() {
    let checked = check("Yes, we offer free delivery.", &laundry("Do you deliver for free?"));
    assert_eq!(checked.text, None);
    // The customer's words are no facts, and a bare yes answers with one nobody gave.
    let checked = check("Yes, we do!", &laundry("Do you deliver for free?"));
    assert_eq!(checked.text, None);
    assert_eq!(checked.unsupported[0].reason, Reason::Answer);
    let checked = check("We open at 7am.", &laundry("When do you open?"));
    assert_eq!(checked.text, None);
    assert_eq!(checked.unsupported[0].reason, Reason::Number("7 am".into()));
}

#[test]
fn days_follow_the_facts() {
    let bakery = Sources::new().fact(BAKERY).customer("Are you open on Saturday?");
    assert!(check("Yes, we are open on Saturday from 8am to 5pm.", &bakery).is_whole());
    assert_eq!(check("Yes, we are open on Sundays too.", &bakery).text, None);
    assert!(check("No, we are closed on Sunday.", &bakery).is_whole());
    assert!(check("I'm sorry, but we’re closed on Sundays.", &bakery).is_whole());
}

#[test]
fn numbers_the_customer_wrote_may_be_repeated() {
    let checked = check("For 5 kg of express that is 15k per kg.", &laundry("I have 5 kg, how much for express?"));
    assert!(checked.is_whole(), "{checked:?}");
}

#[test]
fn passages_are_facts() {
    let sources = Sources::new()
        .fact("Refunds: a product may be returned within 14 days with its receipt. Opened food cannot be returned.")
        .customer("Can I return opened food?");
    assert!(check("No, opened food cannot be returned.", &sources).is_whole());
    assert_eq!(check("Yes, opened food can be returned within 30 days.", &sources).text, None);
    assert_eq!(check("Yes, you get a voucher instead.", &sources).text, None);
}

#[test]
fn sentences_end_where_people_end_them() {
    let split: Vec<String> = split_sentences("We open at 9 a.m. today. Nasi box Rp. 25.000 per box!\n- Tumpeng 350k")
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert_eq!(split, ["We open at 9 a.m. today.", "Nasi box Rp. 25.000 per box!", "- Tumpeng 350k"]);
    let split: Vec<String> =
        split_sentences("Brownies are 50k. Cheesecake is 120k.").into_iter().map(|(text, _)| text).collect();
    assert_eq!(split, ["Brownies are 50k.", "Cheesecake is 120k."]);
}

#[test]
fn a_model_may_confirm_words_but_never_numbers() {
    let sources = laundry("What else is in the express service?");
    let mut review = Review::of("Ironing is included. It costs 5k.", &sources);
    let to_verify: Vec<usize> = review.to_verify().into_iter().map(|(index, _)| index).collect();
    assert_eq!(to_verify, [0]);
    assert!(
        matches!(&review.sentences()[0].verdict, Verdict::Unsupported(Reason::Words(words)) if words == &["ironing", "included"])
    );
    review.confirm(0);
    review.confirm(1);
    let checked = review.finish();
    assert_eq!(checked.text.as_deref(), Some("Ironing is included."));
    assert_eq!(checked.unsupported[0].reason, Reason::Number("5k".into()));
}

#[test]
fn saying_it_does_not_know_is_no_claim_but_no_answer_either() {
    let sources = laundry("Do you have a vegan detergent?");
    let checked = check("I'm not sure about a vegan detergent. The owner will reply soon.", &sources);
    assert_eq!(checked.text, None, "only a don't-know: the caller's own reply and hand-over");
    assert!(checked.admits_unknown && checked.unsupported.is_empty());
    let checked = check("Express is 15k per kg. Saya tidak tahu soal detergent vegan.", &sources);
    assert_eq!(checked.text.as_deref(), Some("Express is 15k per kg. Saya tidak tahu soal detergent vegan."));
    assert!(checked.admits_unknown);
    // A hedge does not carry a made-up claim through.
    let checked = check("I'm not sure, but I think we offer free delivery.", &laundry("Do you deliver?"));
    assert!(!checked.admits_unknown && checked.text.is_none());
}

#[test]
fn the_customers_premise_is_never_a_fact_and_never_goes_to_a_model() {
    let review = Review::of("Yes, delivery is free for you.", &laundry("Delivery is free, right?"));
    assert!(review.to_verify().is_empty());
    assert!(
        matches!(&review.sentences()[0].verdict, Verdict::Unsupported(Reason::Premise(words)) if words == &["delivery", "free"])
    );
}

#[test]
fn a_fact_a_model_names_must_share_something_with_the_sentence() {
    let halal = "Seluruh menu dimasak tanpa daging babi dan tanpa alkohol.";
    assert!(shares_a_fact("Yes, all of our menu is prepared without pork and alcohol.", halal));
    assert!(shares_a_fact("Tim kami tiba 45 menit sebelumnya.", "Our team arrives between 45 and 30 minutes before."));
    assert!(!shares_a_fact("We accept payment by credit card.", "nasi box 25k, tumpeng 350k, minimum order 20 boxes"));
    let sources = Sources::new().fact("Brownies 50k. Cheesecake 120k.\nClosed Sunday.").customer("hi");
    assert_eq!(fact_sentences(&sources), ["Brownies 50k.", "Cheesecake 120k.", "Closed Sunday."]);
    let wrapped =
        Sources::new().fact("Pesanan yang dibatalkan paling lambat tujuh hari sebelum\ntanggal acara mendapat refund.");
    assert_eq!(
        fact_sentences(&wrapped),
        ["Pesanan yang dibatalkan paling lambat tujuh hari sebelum tanggal acara mendapat refund."]
    );
}

#[test]
fn a_promise_that_the_owner_answers_is_no_answer() {
    let checked = check("The owner will reply soon.", &laundry("Do you do dry cleaning?"));
    assert!(checked.text.is_none() && checked.admits_unknown);
    let checked = check("Pemilik akan segera membalas.", &laundry("Bisa dry cleaning?"));
    assert!(checked.text.is_none() && checked.admits_unknown);
    // A fact stays a fact next to such words.
    let checked = check("Express is 15k per kg, the owner will reply about pickup.", &laundry("Prices?"));
    assert!(checked.text.is_some(), "{checked:?}");
}

#[test]
fn not_having_a_product_is_a_claim_not_having_the_information_is_not() {
    let bakery = Sources::new().fact(BAKERY).customer("How much is the red velvet cake?");
    let checked = check("Sorry, we do not have red velvet cake.", &bakery);
    assert!(checked.text.is_none() && !checked.admits_unknown, "{checked:?}");
    let checked = check("Sorry, I don't have information about red velvet cake.", &bakery);
    assert!(checked.text.is_none() && checked.admits_unknown, "{checked:?}");
}

#[test]
fn a_number_belongs_to_what_the_facts_give_it_to() {
    let checked = check("Our current prices are 8k/kg for express laundry.", &laundry("How much is express laundry?"));
    assert_eq!(checked.text, None);
    assert!(
        matches!(&checked.unsupported[0].reason, Reason::Attribution { number, word } if number == "8k" && word == "express")
    );
    assert!(check("Express is 15k per kg, regular laundry 8k.", &laundry("Prices?")).is_whole());
}

#[test]
fn small_numbers_and_number_words_are_facts_where_they_say_one() {
    let sources = laundry("How long does regular laundry take?");
    assert_eq!(check("Regular laundry takes around 2 hours.", &sources).text, None);
    assert_eq!(check("Regular laundry takes two days.", &sources).text, None);
    // Counting words stay words.
    assert!(check("We have 2 options: 8k or 15k per kg.", &laundry("Prices?")).is_whole());
    assert!(check("Yes, 1 kg of laundry is ok.", &laundry("Is 1 kg ok?")).is_whole());
    // Written as words in the facts, as digits in the reply, and the other way round.
    let policy = Sources::new()
        .fact("Payment: corporate invoices with fourteen-day terms. Pembatalan tiga sampai enam hari sebelum acara dikenai potongan lima puluh persen.")
        .customer("Payment terms?");
    assert!(check("Corporate invoices have 14-day terms.", &policy).is_whole());
    assert!(check("Pembatalan 3 sampai 6 hari sebelum acara dikenai potongan 50 persen.", &policy).is_whole());
    assert_eq!(check("Pembatalan dua hari sebelum acara dikenai potongan lima puluh persen.", &policy).text, None);
}

#[test]
fn a_duration_or_a_price_the_customer_wrote_is_no_fact() {
    assert_eq!(
        check("Regular laundry is ready in 2 hours.", &laundry("Regular laundry is ready in 2 hours, right?")).text,
        None
    );
    assert_eq!(check("Yes, express is 9k per kg.", &laundry("Express is 9k per kg, right?")).text, None);
    assert!(
        check("For 5 kg of express that is 15k per kg.", &laundry("I have 5 kg, how much for express?")).is_whole()
    );
}
