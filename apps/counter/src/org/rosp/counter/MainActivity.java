package org.rosp.counter;

import android.app.Activity;
import android.graphics.Color;
import android.os.Bundle;
import android.os.Handler;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.List;

/** Builds its UI in code: listeners, collections and a timer. */
public class MainActivity extends Activity {
    private final List<Integer> history = new ArrayList<Integer>();
    private int count;
    private int ticks;
    private TextView value;
    private TextView log;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(24, 24, 24, 24);

        value = new TextView(this);
        value.setTextSize(40);
        value.setTextColor(Color.rgb(20, 90, 200));
        root.addView(value);

        root.addView(button("Add one", 1));
        root.addView(button("Take two", -2));

        log = new TextView(this);
        root.addView(log);
        setContentView(root);
        show();

        final Handler handler = new Handler();
        handler.postDelayed(new Runnable() {
            @Override
            public void run() {
                ticks++;
                show();
                handler.postDelayed(this, 1000);
            }
        }, 1000);
    }

    private Button button(String label, final int delta) {
        Button b = new Button(this);
        b.setText(label);
        b.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View v) {
                count += delta;
                history.add(count);
                show();
            }
        });
        return b;
    }

    private void show() {
        value.setText("Count: " + count);
        StringBuilder sb = new StringBuilder("History:");
        for (int n : history) {
            sb.append(' ').append(n);
        }
        log.setText(sb.append("\nUptime: ").append(ticks).append("s"));
    }
}
