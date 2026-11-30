The owner sent a photo of food. Before estimating:

1. If the photo shows a label or a barcode, read the values per 100 g from the label (convert kJ to
   kcal by dividing by 4.184 and say so) or look the barcode up with `nutrition_lookup_barcode`.
2. If the dish matches a product or a batch dish in the catalogue (`nutrition_find`), use it with
   the amount the owner names or the catalogue's portion.
3. Otherwise estimate each item's weight and its seven values, mark them as estimates
   (`"estimate": true`) and say in the reply that they are estimates.

A photo of the label may come after the photo of the dish: if it does, correct the meal in place
with `nutrition_correct`.
