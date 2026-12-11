//! Lists the view models give Slint.

use std::rc::Rc;

use slint::{Model, ModelRc, VecModel};

/// Puts `rows` into `model` in place and returns that model, for a list a view model sends again
/// on every refresh: a row that is there already is set only where it differs, and rows are added
/// or taken off at the end. Slint keeps the controls it made for the rows that stay, and the
/// keyboard on one of them; a new model, or `set_vec`, makes every control again, and the keyboard
/// goes with the old one (#212).
pub fn keep<T: Clone + PartialEq + 'static>(model: &Rc<VecModel<T>>, rows: Vec<T>) -> ModelRc<T> {
    for (i, row) in rows.iter().enumerate() {
        if i >= model.row_count() {
            model.push(row.clone());
        } else if model.row_data(i).as_ref() != Some(row) {
            model.set_row_data(i, row.clone());
        }
    }
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    ModelRc::from(model.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(model: &ModelRc<i32>) -> Vec<i32> {
        model.iter().collect()
    }

    #[test]
    fn keep_hands_back_the_same_model_with_the_rows_given() {
        let model = Rc::new(VecModel::default());
        let same = ModelRc::from(model.clone());

        let first = keep(&model, vec![1, 2, 3]);
        assert!(first == same);
        assert_eq!(rows(&first), [1, 2, 3]);

        let changed = keep(&model, vec![1, 5, 3]);
        assert!(changed == same);
        assert_eq!(rows(&changed), [1, 5, 3]);

        let grown = keep(&model, vec![1, 5, 3, 4, 6]);
        assert!(grown == same);
        assert_eq!(rows(&grown), [1, 5, 3, 4, 6]);

        let shrunk = keep(&model, vec![7, 5]);
        assert!(shrunk == same);
        assert_eq!(rows(&shrunk), [7, 5]);

        let emptied = keep(&model, Vec::new());
        assert!(emptied == same);
        assert_eq!(rows(&emptied), Vec::<i32>::new());
    }
}
