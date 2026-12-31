package com.acme.planted;

import android.app.Activity;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;

/** A shop with one bug: paying for an empty cart. */
public class Main extends Activity {
    private int cart = 2;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout screen = new LinearLayout(this);
        screen.setOrientation(LinearLayout.VERTICAL);
        add(screen, "Add", this::fill);
        add(screen, "Pay", this::pay);
        setContentView(screen);
    }

    private void add(LinearLayout screen, String label, Runnable action) {
        Button button = new Button(this);
        button.setText(label);
        button.setOnClickListener(view -> action.run());
        screen.addView(button, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
    }

    private void fill() {
        cart++;
    }

    private void pay() {
        if (cart == 0) {
            throw new IllegalStateException("nothing to pay for");
        }
        cart--;
    }
}
