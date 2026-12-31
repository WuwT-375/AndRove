package wtf.rove.androve

import android.content.Intent
import android.os.Bundle
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.ListView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity

/**
 * Public game search from the desktop terminal (`terminal/src/search.rs`).
 * The worker prints one game per line: place id, name, playing, creator.
 * No cookie is sent.
 */
class ActivitySearch : AppCompatActivity() {
    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    private val Hits = ArrayList<Long>()

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_search)
        val AccountId = intent.getStringExtra(ExtraId).orEmpty()
        findViewById<Button>(R.id.SearchButton).setOnClickListener {
            val Query = findViewById<EditText>(R.id.SearchField).text.toString().trim()
            if (Query.isEmpty()) {
                return@setOnClickListener
            }
            findViewById<Button>(R.id.SearchButton).isEnabled = false
            Thread {
                val Result = WorkerQuery.Search(this, Query)
                runOnUiThread {
                    findViewById<Button>(R.id.SearchButton).isEnabled = true
                    if (Result.Error != null) {
                        Toast.makeText(this, Result.Error, Toast.LENGTH_LONG).show()
                        return@runOnUiThread
                    }
                    Hits.clear()
                    val Lines = ArrayList<String>()
                    for (Row in Result.Rows) {
                        Hits.add(Row.PlaceId)
                        Lines.add("${Row.Name}\n${Row.PlaceId} · ${Row.Playing} playing · ${Row.Creator}")
                    }
                    if (Lines.isEmpty()) {
                        Lines.add("No games")
                    }
                    findViewById<ListView>(R.id.SearchResults).adapter =
                        ArrayAdapter(this, R.layout.account_row, Lines)
                }
            }.start()
        }
        findViewById<ListView>(R.id.SearchResults).setOnItemClickListener { _, _, Index, _ ->
            if (Index !in Hits.indices || AccountId.isEmpty()) {
                return@setOnItemClickListener
            }
            startActivity(
                Intent(this, ActivitySession::class.java)
                    .putExtra(ActivitySession.ExtraId, AccountId)
                    .putExtra(ActivitySession.ExtraPlace, Hits[Index])
                    .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP),
            )
        }
    }

    companion object {
        const val ExtraId = "AccountId"
    }
}
